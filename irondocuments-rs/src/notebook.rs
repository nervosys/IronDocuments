// SPDX-License-Identifier: AGPL-3.0-or-later

//! Notes use the same block log as prose. The notebook orders those blocks by
//! section and page, with stable page identities independent of display order.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::PdfError;
use crate::adf::oplog::{Change, OpLog};
use crate::doc::{Block, Footnote, Inline, List, ListItem, Section, SectionKind, SemanticDoc};
use crate::id::NodeId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Notebook {
    pub sections: Vec<NoteSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NoteSection {
    pub id: u32,
    pub title: String,
    pub pages: Vec<NotePage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotePage {
    pub id: u32,
    pub title: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// What to export from a notebook, addressed by its stable identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    Page(u32),
    Section(u32),
}

impl ExportScope {
    pub fn from_ids(page: Option<u32>, section: Option<u32>) -> Result<Option<Self>, PdfError> {
        match (page, section) {
            (Some(id), None) => Ok(Some(Self::Page(id))),
            (None, Some(id)) => Ok(Some(Self::Section(id))),
            (None, None) => Ok(None),
            (Some(_), Some(_)) => Err(PdfError::Unsupported(
                "select either a note page or a notebook section".into(),
            )),
        }
    }

    pub fn from_parameters(params: &serde_json::Value) -> Result<Option<Self>, PdfError> {
        let id = |key: &str| {
            params
                .get(key)
                .map(|value| {
                    value
                        .as_u64()
                        .and_then(|id| u32::try_from(id).ok())
                        .ok_or_else(|| {
                            PdfError::Unsupported(format!(
                                "{key} must be a nonnegative 32-bit integer"
                            ))
                        })
                })
                .transpose()
        };
        Self::from_ids(id("note_page")?, id("note_section")?)
    }
}

/// Structural commands in the notebook log. An omitted ID on add gets a new
/// identity; history retains the assigned ID when undoing or redoing an edit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum NotebookEdit {
    AddSection {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<usize>,
    },
    RemoveSection {
        id: u32,
    },
    RenameSection {
        id: u32,
        title: String,
    },
    AddPage {
        section: u32,
        title: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tags: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<usize>,
    },
    RemovePage {
        id: u32,
    },
    ToggleTag {
        id: u32,
        tag: String,
    },
    RenamePage {
        id: u32,
        title: String,
    },
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub section: u32,
    pub page: u32,
    pub title: String,
    pub block: Option<NodeId>,
    pub text: String,
}

impl Notebook {
    /// Build the initial ADF snapshot. The order of its semantic sections
    /// defines the original IDs, just as it does for a presentation.
    pub fn new_document(title: &str) -> Result<SemanticDoc, &'static str> {
        check_title(title)?;
        Ok(SemanticDoc {
            title: Some(title.trim().into()),
            sections: vec![
                note(SectionKind::NotebookSection, "General"),
                note(SectionKind::Page, "Untitled"),
            ],
            ..Default::default()
        })
    }

    pub fn new_file(title: &str) -> Result<Vec<u8>, &'static str> {
        Ok(crate::adf::AdfWriter::new().write(&Self::new_document(title)?, "adf"))
    }

    pub fn section_ids(&self) -> impl Iterator<Item = u32> {
        self.sections.iter().flat_map(|section| {
            std::iter::once(section.id).chain(section.pages.iter().map(|page| page.id))
        })
    }

    pub fn from_sections(sections: &[Section]) -> Result<Option<Self>, &'static str> {
        if !sections.iter().any(|section| section.kind.is_notebook()) {
            return Ok(None);
        }
        let mut notebook = Notebook {
            sections: Vec::new(),
        };
        for (index, section) in sections.iter().enumerate() {
            let id = u32::try_from(index).map_err(|_| "too many notebook pages and sections")?;
            let title = section
                .title
                .as_deref()
                .ok_or("notebook entries need a title")?;
            check_title(title)?;
            if !section.notes.is_empty() || section.page_size.is_some() {
                return Err("notebook entries have unexpected speaker notes or geometry");
            }
            match section.kind {
                SectionKind::NotebookSection if section.blocks.is_empty() => {
                    notebook.sections.push(NoteSection {
                        id,
                        title: title.into(),
                        pages: Vec::new(),
                    });
                }
                SectionKind::Page => notebook
                    .sections
                    .last_mut()
                    .ok_or("a notebook page must follow its section")?
                    .pages
                    .push(NotePage {
                        id,
                        title: title.into(),
                        tags: Vec::new(),
                    }),
                _ => return Err("a notebook contains only section headings and note pages"),
            }
        }
        Ok(Some(notebook))
    }

    pub fn pages(&self) -> impl Iterator<Item = &NotePage> {
        self.sections.iter().flat_map(|section| &section.pages)
    }

    fn page_position(&self, id: u32) -> Result<(usize, usize), &'static str> {
        self.sections
            .iter()
            .enumerate()
            .find_map(|(section, group)| {
                group
                    .pages
                    .iter()
                    .position(|page| page.id == id)
                    .map(|page| (section, page))
            })
            .ok_or("that notebook page does not exist")
    }

    fn section_position(&self, id: u32) -> Result<usize, &'static str> {
        self.sections
            .iter()
            .position(|section| section.id == id)
            .ok_or("that notebook section does not exist")
    }

    fn has_id(&self, id: u32) -> bool {
        self.sections.iter().any(|section| section.id == id)
            || self.pages().any(|page| page.id == id)
    }

    /// Apply a validated edit and return its inverse.
    pub fn apply(&mut self, edit: &NotebookEdit) -> Result<NotebookEdit, &'static str> {
        use NotebookEdit::*;
        match edit {
            AddSection { id, title, at } => {
                check_title(title)?;
                let id = self.unused(*id)?;
                let at = insertion(*at, self.sections.len())?;
                self.sections.insert(
                    at,
                    NoteSection {
                        id,
                        title: title.clone(),
                        pages: Vec::new(),
                    },
                );
                Ok(RemoveSection { id })
            }
            RemoveSection { id } => {
                let at = self.section_position(*id)?;
                if self.sections.len() == 1 || !self.sections[at].pages.is_empty() {
                    return Err(
                        "removing a notebook section requires another section and an empty page list",
                    );
                }
                let section = self.sections.remove(at);
                Ok(AddSection {
                    id: Some(*id),
                    title: section.title,
                    at: Some(at),
                })
            }
            RenameSection { id, title } => {
                check_title(title)?;
                let at = self.section_position(*id)?;
                let title = std::mem::replace(&mut self.sections[at].title, title.clone());
                Ok(RenameSection { id: *id, title })
            }
            AddPage {
                id,
                section,
                title,
                tags,
                at,
            } => {
                check_title(title)?;
                let id = self.unused(*id)?;
                let group = self.section_position(*section)?;
                if tags.len() > 32 || tags.iter().any(|tag| !valid_tag(tag)) {
                    return Err("a notebook page accepts at most 32 tags of up to 64 bytes");
                }
                let mut tags = tags.clone();
                tags.sort();
                tags.dedup();
                let pages = &mut self.sections[group].pages;
                let at = insertion(*at, pages.len())?;
                pages.insert(
                    at,
                    NotePage {
                        id,
                        title: title.clone(),
                        tags,
                    },
                );
                Ok(RemovePage { id })
            }
            RemovePage { id } => {
                let (group, at) = self.page_position(*id)?;
                let section = &mut self.sections[group];
                let page = section.pages.remove(at);
                Ok(AddPage {
                    section: section.id,
                    id: Some(*id),
                    title: page.title,
                    tags: page.tags,
                    at: Some(at),
                })
            }
            ToggleTag { id, tag } => {
                let tag = tag.trim();
                if !valid_tag(tag) {
                    return Err("a notebook tag must be between 1 and 64 bytes on one line");
                }
                let (section, page) = self.page_position(*id)?;
                let tags = &mut self.sections[section].pages[page].tags;
                if let Some(index) = tags.iter().position(|existing| existing == tag) {
                    tags.remove(index);
                } else {
                    if tags.len() == 32 {
                        return Err("a notebook page can hold at most 32 tags");
                    }
                    tags.push(tag.to_string());
                    tags.sort();
                }
                Ok(ToggleTag {
                    id: *id,
                    tag: tag.to_string(),
                })
            }
            RenamePage { id, title } => {
                check_title(title)?;
                let (section, page) = self.page_position(*id)?;
                let title =
                    std::mem::replace(&mut self.sections[section].pages[page].title, title.clone());
                Ok(RenamePage { id: *id, title })
            }
        }
    }

    fn unused(&self, id: Option<u32>) -> Result<u32, &'static str> {
        id.filter(|id| *id < u32::MAX && !self.has_id(*id))
            .ok_or("that notebook identity is missing, reserved or already in use")
    }

    pub fn replay(&self, log: &OpLog) -> Notebook {
        let mut notebook = self.clone();
        for operation in log.ops() {
            if let Change::NotebookStructure { edit } = &operation.change {
                // Merged logs can contain conflicting edits. Log order gives
                // every replica the same first valid operation.
                let _ = notebook.apply(edit);
            }
        }
        notebook
    }

    pub fn assign_id(&self, log: &OpLog, edit: &mut NotebookEdit) -> Result<(), &'static str> {
        let id = match edit {
            NotebookEdit::AddSection { id, .. } | NotebookEdit::AddPage { id, .. } => id,
            _ => return Ok(()),
        };
        if id.is_some() {
            return Ok(());
        }
        let base_max = self
            .sections
            .iter()
            .map(|s| s.id)
            .chain(self.pages().map(|p| p.id))
            .max();
        let last_id = log
            .ops()
            .filter_map(|op| match &op.change {
                Change::NotebookStructure {
                    edit: NotebookEdit::AddSection { id, .. },
                }
                | Change::NotebookStructure {
                    edit: NotebookEdit::AddPage { id, .. },
                } => *id,
                _ => None,
            })
            .chain(base_max)
            .max()
            .unwrap_or(0);
        *id = last_id.checked_add(1).filter(|id| *id < u32::MAX);
        id.map(|_| ()).ok_or("no notebook identities remain")
    }

    pub fn search(&self, log: &OpLog, query: &str) -> Result<Vec<SearchHit>, &'static str> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return Err("enter a notebook search term");
        }
        let matches = |text: &str| text.to_lowercase().contains(&query);
        let mut blocks: BTreeMap<_, _> = log.sections_with_ids().into_iter().collect();
        let mut hits = Vec::new();
        for section in &self.sections {
            for page in &section.pages {
                let mut add = |block, text| {
                    hits.push(SearchHit {
                        section: section.id,
                        page: page.id,
                        title: page.title.clone(),
                        block,
                        text,
                    });
                    hits.len() == 100
                };
                if matches(&page.title) && add(None, page.title.clone()) {
                    return Ok(hits);
                }
                for tag in &page.tags {
                    if matches(tag) && add(None, format!("{} · {}", page.title, tag)) {
                        return Ok(hits);
                    }
                }
                for (id, block) in blocks.remove(&page.id).unwrap_or_default() {
                    let mut text = String::new();
                    crate::doc::block_text_into(&block, &mut text);
                    if matches(&text) && add(Some(id), text.trim().to_string()) {
                        return Ok(hits);
                    }
                }
            }
        }
        Ok(hits)
    }

    /// Export a selection from the semantic view in the notebook's current order.
    pub fn export(
        &self,
        document: &SemanticDoc,
        scope: ExportScope,
        format: &str,
    ) -> Result<String, PdfError> {
        let range = match scope {
            ExportScope::Page(id) => {
                if !self.pages().any(|page| page.id == id) {
                    return Err(PdfError::Unsupported(format!("no note page with ID {id}")));
                }
                self.section_ids()
                    .position(|entry| entry == id)
                    .map(|start| start..start + 1)
            }
            ExportScope::Section(id) => {
                let section = self
                    .sections
                    .iter()
                    .find(|section| section.id == id)
                    .ok_or_else(|| {
                        PdfError::Unsupported(format!("no notebook section with ID {id}"))
                    })?;
                self.section_ids()
                    .position(|entry| entry == id)
                    .map(|start| start..start + 1 + section.pages.len())
            }
        };
        let sections = range
            .and_then(|range| document.sections.get(range))
            .ok_or_else(|| {
                PdfError::ExportError("the notebook hierarchy and page content disagree".into())
            })?;
        let mut selection = SemanticDoc {
            sections: sections.to_vec(),
            ..SemanticDoc::default()
        };
        selection.footnotes = selected_footnotes(&mut selection.sections, &document.footnotes);
        match format.to_ascii_lowercase().as_str() {
            "markdown" | "md" | "gfm" => Ok(crate::doc::to_markdown(&selection)),
            "html" => Ok(crate::doc::to_html(&selection)),
            _ => Err(PdfError::Unsupported(
                "note page and section export supports Markdown and HTML".into(),
            )),
        }
    }

    /// Materialize the notebook for normal rendering, text extraction and
    /// export. Before the first edit, an ADF snapshot alone supplies blocks.
    pub fn materialize(&self, document: &mut SemanticDoc, log: &OpLog) {
        if log.is_empty() {
            return;
        }
        let mut blocks: BTreeMap<u32, Vec<Block>> = log
            .sections_with_ids()
            .into_iter()
            .map(|(id, blocks)| (id, blocks.into_iter().map(|(_, block)| block).collect()))
            .collect();
        document.sections = self
            .sections
            .iter()
            .flat_map(|section| {
                std::iter::once(note(SectionKind::NotebookSection, &section.title))
                    .chain(section.pages.iter().map(|page| Section {
                        blocks: blocks.remove(&page.id).unwrap_or_default(),
                        ..note(SectionKind::Page, &page.title)
                    }))
                    .collect::<Vec<_>>()
            })
            .collect();
    }
}

/// Keep footnotes reached by the export and number them in order of reference.
fn selected_footnotes(sections: &mut [Section], source: &[Footnote]) -> Vec<Footnote> {
    if source.is_empty() {
        return Vec::new();
    }
    let mut selected = Vec::new();
    let mut indices = BTreeMap::new();
    let mut original_ids = Vec::new();
    let reindex =
        |blocks: &mut [Block], indices: &mut BTreeMap<_, _>, original_ids: &mut Vec<_>| {
            remap_footnotes(blocks, &mut |index| {
                if index < source.len() {
                    *indices.entry(index).or_insert_with(|| {
                        original_ids.push(index);
                        original_ids.len() - 1
                    })
                } else {
                    index
                }
            });
        };
    for section in sections {
        reindex(&mut section.blocks, &mut indices, &mut original_ids);
    }
    while let Some(index) = original_ids.get(selected.len()).copied() {
        let mut footnote = source[index].clone();
        reindex(&mut footnote.blocks, &mut indices, &mut original_ids);
        selected.push(footnote);
    }
    selected
}

fn remap_footnotes(blocks: &mut [Block], reindex: &mut impl FnMut(usize) -> usize) {
    for block in blocks {
        match block {
            Block::Heading { content, .. } | Block::Paragraph { content, .. } => {
                for inline in content {
                    if let Inline::FootnoteRef { index } = inline {
                        *index = reindex(*index);
                    }
                }
            }
            Block::Quote { blocks } => remap_footnotes(blocks, reindex),
            Block::Frame(frame) => remap_footnotes(&mut frame.blocks, reindex),
            Block::List(list) => {
                for item in &mut list.items {
                    remap_footnotes(&mut item.blocks, reindex);
                }
            }
            Block::Table(table) => {
                for cell in table.rows.iter_mut().flat_map(|row| &mut row.cells) {
                    remap_footnotes(&mut cell.blocks, reindex);
                }
            }
            Block::Code { .. } | Block::Figure { .. } | Block::Divider | Block::PageBreak => {}
        }
    }
}

pub fn task_block(text: &str, checked: bool) -> Block {
    Block::List(List {
        items: vec![ListItem {
            blocks: vec![Block::paragraph(text)],
            checked: Some(checked),
        }],
        ..List::default()
    })
}

fn note(kind: SectionKind, title: &str) -> Section {
    Section {
        kind,
        title: Some(title.into()),
        ..Section::default()
    }
}

fn valid_tag(tag: &str) -> bool {
    !tag.trim().is_empty()
        && tag == tag.trim()
        && tag.len() <= 64
        && !tag.chars().any(char::is_control)
}

fn check_title(title: &str) -> Result<(), &'static str> {
    if title.trim().is_empty() || title.len() > 1024 || title.chars().any(char::is_control) {
        return Err("a notebook title must be between 1 and 1024 bytes on one line");
    }
    Ok(())
}

fn insertion(at: Option<usize>, len: usize) -> Result<usize, &'static str> {
    let at = at.unwrap_or(len);
    (at <= len)
        .then_some(at)
        .ok_or("the position is outside the notebook section")
}
