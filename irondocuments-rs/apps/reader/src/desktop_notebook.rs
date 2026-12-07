// SPDX-License-Identifier: AGPL-3.0-or-later

use super::*;
use irondocuments::doc::{Block, block_text_into};
use irondocuments::id::NodeId;
use irondocuments::notebook::{ExportScope, NoteSection, Notebook};

impl App {
    fn note_section<'a>(&self, notebook: &'a Notebook) -> Option<&'a NoteSection> {
        let selected = self.tabs.active().and_then(|tab| tab.empty_note_section);
        let visible = self.session().and_then(Session::note_on_page);
        notebook
            .sections
            .iter()
            .find(|section| selected == Some(section.id) && section.pages.is_empty())
            .or_else(|| {
                notebook
                    .sections
                    .iter()
                    .find(|section| section.pages.iter().any(|page| Some(page.id) == visible))
            })
            .or_else(|| notebook.sections.first())
    }

    pub(super) fn select_note_section(&mut self, id: u32) {
        let Some(notebook) = self.session().and_then(Session::notebook) else {
            return;
        };
        let Some(section) = notebook.sections.iter().find(|section| section.id == id) else {
            return;
        };
        if let Some(page) = section.pages.first() {
            self.select_note_page(page.id);
        } else if let Some(tab) = self.tabs.active_mut() {
            tab.empty_note_section = Some(id);
            tab.selected = None;
            self.pane = Pane::Page;
        }
    }

    pub(super) fn select_note_page(&mut self, id: u32) {
        let page = self
            .session()
            .and_then(|session| session.first_page_of_note(id));
        if let Some(page) = page {
            if let Some(tab) = self.tabs.active_mut() {
                tab.empty_note_section = None;
                tab.prose_section = id;
                tab.selected = None;
            }
            let _ = self.run_for_person("goto_page", &serde_json::json!({"page": page}));
            self.pane = Pane::Page;
        }
    }

    pub(super) fn note_export_scope(&self, section: bool) -> Option<ExportScope> {
        let session = self.session()?;
        let notebook = session.notebook()?;
        let group = self.note_section(&notebook)?;
        if section {
            Some(ExportScope::Section(group.id))
        } else {
            let id = session.note_on_page()?;
            group
                .pages
                .iter()
                .any(|page| page.id == id)
                .then_some(ExportScope::Page(id))
        }
    }

    pub(super) fn toggle_note_task(&mut self, target: NodeId, item: usize, checked: bool) {
        let Some(base) = self.base_revision() else {
            return;
        };
        let result = self.run_for_person("execute_transaction", &serde_json::json!({
            "base_revision": base,
            "commands": [{"command": "set_note_task", "target": target, "item": item, "checked": checked}]
        }));
        self.status = outcome(
            &result,
            if checked {
                "Task complete."
            } else {
                "Task reopened."
            }
            .into(),
        );
    }

    pub(super) fn toggle_note_tag(&mut self, tag: &str) {
        let Some(base) = self.base_revision() else {
            return;
        };
        let page = self.prose_section();
        let result = self.run_for_person("execute_transaction", &serde_json::json!({
            "base_revision": base,
            "commands": [{"command": "edit_notebook", "edit": "toggle_tag", "id": page, "tag": tag}]
        }));
        self.status = outcome(&result, format!("Updated tag {tag}."));
    }

    pub(super) fn new_note_entry(&mut self, section: bool) {
        let Some(notebook) = self.session().and_then(Session::notebook) else {
            self.status = "Open a notebook first.".into();
            return;
        };
        let Some(base) = self.base_revision() else {
            return;
        };
        let Some(group) = self.note_section(&notebook) else {
            return;
        };
        let group_id = group.id;
        let command = if section {
            serde_json::json!({"command": "edit_notebook", "edit": "add_section",
                "title": format!("Section {}", notebook.sections.len() + 1)})
        } else {
            serde_json::json!({"command": "edit_notebook", "edit": "add_page",
                "section": group_id, "title": format!("Page {}", group.pages.len() + 1)})
        };
        let result = self.run_for_person(
            "execute_transaction",
            &serde_json::json!({
                "base_revision": base, "commands": [command]
            }),
        );
        self.status = outcome(
            &result,
            if section {
                "Section added."
            } else {
                "Page added."
            }
            .into(),
        );
        if result.get("error").is_none()
            && let Some(updated) = self.session().and_then(Session::notebook)
        {
            if section {
                if let Some(group) = updated.sections.last() {
                    self.select_note_section(group.id);
                }
            } else if let Some(page) = updated
                .sections
                .iter()
                .find(|group| group.id == group_id)
                .and_then(|group| group.pages.last())
            {
                self.select_note_page(page.id);
            }
        }
    }

    pub(super) fn view_notebook_chrome(
        &self,
        session: &Session,
        area: Rect,
        frame: &mut Frame<'_>,
    ) -> Option<Rect> {
        let notebook = session.notebook()?;
        let group = self.note_section(&notebook)?;
        let palette = self.palette();
        frame.painter().fill_rect(area, palette.canvas, 0.0);
        let labels = area.inner(&Margin::uniform(8.0));
        let tab_width = 116.0;
        let tab_count = ((labels.width / tab_width) as usize).max(1);
        let group_index = notebook
            .sections
            .iter()
            .position(|entry| entry.id == group.id)
            .unwrap_or(0);
        let start = group_index.saturating_sub(tab_count.saturating_sub(1));
        for (index, section) in notebook
            .sections
            .iter()
            .skip(start)
            .take(tab_count)
            .enumerate()
        {
            if let Some(tab) = Rect::new(
                labels.x + index as f32 * tab_width,
                labels.y,
                tab_width - 4.0,
                30.0,
            )
            .intersection(&labels)
            {
                let background = if group.id == section.id {
                    palette.selection
                } else {
                    palette.panel
                };
                self.chip(
                    &truncate(&section.title, 18),
                    "note_section",
                    Msg::NoteSection(section.id),
                    tab,
                    background,
                    palette.text,
                    frame,
                );
            }
        }

        let y = labels.y + 38.0;
        let title_button = Rect::new(labels.x, y, labels.width.min(112.0), 28.0);
        self.button(
            "Rename section",
            "note_rename_section",
            Msg::NoteTitle(group.id, true),
            title_button,
            frame,
        );
        if !group.pages.is_empty()
            && let Some(id) = session.note_on_page()
        {
            self.button(
                "Rename page",
                "note_rename_page",
                Msg::NoteTitle(id, false),
                Rect::new(title_button.right() + 4.0, y, 108.0, 28.0),
                frame,
            );
            self.button(
                "Add paragraph",
                "note_add_paragraph",
                Msg::EditInline(InlineTarget {
                    section: id,
                    block: None,
                }),
                Rect::new(title_button.right() + 116.0, y, 108.0, 28.0),
                frame,
            );
        }
        let y = y + 34.0;
        let navigation_width =
            labels.width.min(224.0) * if labels.width < 440.0 { 0.36 } else { 1.0 };
        let list = Rect::new(
            labels.x,
            y,
            navigation_width,
            (labels.bottom() - y).max(0.0),
        );
        frame.painter().fill_rect(list, palette.panel, 6.0);
        let page_id = session.note_on_page();
        let page_index = group
            .pages
            .iter()
            .position(|entry| Some(entry.id) == page_id)
            .unwrap_or(0);
        let capacity = ((list.height - 36.0).max(0.0) / 30.0) as usize;
        let mut row = 0;
        for (index, tab) in self
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.session().is_some_and(Session::is_notebook))
            .take((capacity / 3).max(1))
        {
            let rect = Rect::new(
                list.x + 4.0,
                list.y + 4.0 + row as f32 * 30.0,
                (list.width - 8.0).max(0.0),
                27.0,
            );
            let background = if Some(index) == self.tabs.active_index() {
                palette.selection
            } else {
                palette.raised
            };
            if let Some(rect) = rect.intersection(&list) {
                self.chip(
                    &truncate(&tab.title(), 24),
                    "note_notebook",
                    Msg::ActivateTab(index),
                    rect,
                    background,
                    palette.text,
                    frame,
                );
            }
            row += 1;
        }
        let capacity = capacity.saturating_sub(row);
        for page in group
            .pages
            .iter()
            .skip(page_index.saturating_sub(capacity.saturating_sub(1)))
            .take(capacity)
        {
            let rect = Rect::new(
                list.x + 4.0,
                list.y + 4.0 + row as f32 * 30.0,
                (list.width - 8.0).max(0.0),
                27.0,
            );
            let background = if Some(page.id) == page_id {
                palette.selection
            } else {
                palette.panel
            };
            self.chip(
                &truncate(
                    &if page.tags.is_empty() {
                        page.title.clone()
                    } else {
                        format!("{} · {}", page.title, page.tags.join(", "))
                    },
                    26,
                ),
                "note_page",
                Msg::NotePage(page.id),
                rect,
                background,
                palette.text,
                frame,
            );
            row += 1;
        }
        let add = Rect::new(
            list.x + 4.0,
            list.y + 4.0 + row as f32 * 30.0,
            (list.width - 8.0).max(0.0),
            27.0,
        );
        if let Some(add) = add.intersection(&list) {
            self.button(
                "New page",
                "note_add_page",
                Msg::Ribbon("notes_new_page"),
                add,
                frame,
            );
        }
        let mut canvas = Rect::new(
            list.right() + 8.0,
            y,
            (labels.right() - list.right() - 8.0).max(0.0),
            list.height,
        );
        if group.pages.is_empty() {
            Label::new("Add a page to this section.")
                .fg(palette.text_muted)
                .render(canvas, frame);
        } else {
            if let Some(id) = page_id {
                canvas = self.view_note_tasks(session, id, canvas, frame);
            }
            return Some(canvas);
        }
        None
    }

    fn view_note_tasks(
        &self,
        session: &Session,
        page: u32,
        area: Rect,
        frame: &mut Frame<'_>,
    ) -> Rect {
        let mut x = area.x;
        for (target, block) in session.editable_blocks(page).unwrap_or_default() {
            let Block::List(list) = block else { continue };
            for (index, item) in list.items.iter().enumerate() {
                let Some(checked) = item.checked else {
                    continue;
                };
                if x + 148.0 > area.right() || area.height < 64.0 {
                    break;
                }
                let mut text = String::new();
                for block in &item.blocks {
                    block_text_into(block, &mut text);
                }
                let label = format!(
                    "{} {}",
                    if checked { "☑" } else { "☐" },
                    truncate(text.trim(), 15)
                );
                self.button(
                    &label,
                    "note_task",
                    Msg::NoteTask(target, index, !checked),
                    Rect::new(x, area.y, 144.0, 28.0),
                    frame,
                );
                x += 148.0;
            }
        }
        if x == area.x {
            area
        } else {
            Rect::new(area.x, area.y + 32.0, area.width, area.height - 32.0)
        }
    }
}
