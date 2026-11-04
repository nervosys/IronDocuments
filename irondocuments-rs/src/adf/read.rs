// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading ADF files.
//!
//! [`AdfDoc`] borrows the file rather than owning it, so the caller decides
//! whether the bytes came from a read, a memory map or a network buffer. Opening
//! parses the header and the chunk table and nothing else — for a large
//! document that is a few kilobytes regardless of its size — and every accessor
//! decodes only the chunk it was asked for.

use std::collections::HashMap;

use crate::doc::{Asset, Footnote, Section, SemanticDoc};
use crate::sheet::{DefinedName, Sheet, Workbook};

use super::codec::{self, Meta, StringHeap};
use super::index::{Embeddings, RetrievalChunk, TermIndex};
use super::oplog::OpLog;
use super::provenance::ProvenanceTable;
use super::wire::Reader;
use super::{AdfError, ChunkEntry, ChunkKind, ENTRY_LEN, Header, Profile};

/// A document opened from ADF bytes.
#[derive(Debug)]
pub struct AdfDoc<'a> {
    bytes: &'a [u8],
    header: Header,
    entries: Vec<ChunkEntry>,
    /// Chunks whose payload had to be inflated, kept so accessors can hand out
    /// slices with the same lifetime regardless of whether they were stored
    /// compressed.
    inflated: HashMap<(u16, u32), Vec<u8>>,
    strings_key: Option<(u16, u32)>,
}

impl<'a> AdfDoc<'a> {
    /// Whether `bytes` looks like an ADF document.
    pub fn sniff(bytes: &[u8]) -> bool {
        bytes.starts_with(&super::MAGIC)
    }

    /// Open a document, reading only the header and chunk table.
    pub fn open(bytes: &'a [u8]) -> Result<AdfDoc<'a>, AdfError> {
        let header = Header::read(bytes)?;

        let start = header.chunk_table_offset as usize;
        let len = (header.chunk_count as usize)
            .checked_mul(ENTRY_LEN)
            .ok_or(AdfError::Malformed("chunk table length overflows"))?;
        let table = bytes
            .get(start..start.checked_add(len).ok_or(AdfError::Truncated)?)
            .ok_or(AdfError::Truncated)?;

        let mut reader = Reader::new(table);
        let mut entries = Vec::with_capacity(header.chunk_count as usize);
        for _ in 0..header.chunk_count {
            let entry = ChunkEntry::read(&mut reader)?;
            // Validate the span now. Every accessor below then works from an
            // entry known to be in range, instead of re-checking each time.
            let end = (entry.offset as usize)
                .checked_add(entry.len as usize)
                .ok_or(AdfError::Malformed("chunk extends past usize"))?;
            if end > bytes.len() {
                return Err(AdfError::Truncated);
            }
            entries.push(entry);
        }

        let mut document = AdfDoc {
            bytes,
            header,
            entries,
            inflated: HashMap::new(),
            strings_key: None,
        };
        document.inflate_all()?;
        document.strings_key = document
            .find(ChunkKind::Strings, 0)
            .map(|entry| (entry.kind.to_u16(), entry.id));
        Ok(document)
    }

    /// Inflate every compressed chunk up front.
    ///
    /// Compressed payloads cannot be borrowed from the file, and returning
    /// owned bytes from some accessors and borrowed from others would push that
    /// distinction onto every caller. Inflating here keeps one shape; the
    /// uncompressed path — which is the one that matters for large assets and
    /// embeddings — still borrows directly.
    fn inflate_all(&mut self) -> Result<(), AdfError> {
        for entry in &self.entries {
            if !entry.is_compressed() {
                continue;
            }
            let raw = self
                .bytes
                .get(entry.offset as usize..(entry.offset as usize + entry.len as usize))
                .ok_or(AdfError::Truncated)?;
            let payload =
                miniz_oxide::inflate::decompress_to_vec_with_limit(raw, entry.raw_len as usize)
                    .map_err(|_| AdfError::Malformed("chunk failed to inflate"))?;
            self.inflated
                .insert((entry.kind.to_u16(), entry.id), payload);
        }
        Ok(())
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn doc_id(&self) -> [u8; 16] {
        self.header.doc_id
    }

    pub fn chunks(&self) -> &[ChunkEntry] {
        &self.entries
    }

    fn find(&self, kind: ChunkKind, id: u32) -> Option<&ChunkEntry> {
        self.entries
            .iter()
            .find(|entry| entry.kind == kind && entry.id == id)
    }

    /// Borrow a chunk's payload, inflating transparently.
    pub fn chunk(&self, kind: ChunkKind, id: u32) -> Option<&[u8]> {
        let entry = self.find(kind, id)?;
        if entry.is_compressed() {
            return self.inflated.get(&(kind.to_u16(), id)).map(Vec::as_slice);
        }
        self.bytes
            .get(entry.offset as usize..(entry.offset as usize + entry.len as usize))
    }

    /// How many chunks of a kind the file holds.
    pub fn count_of(&self, kind: ChunkKind) -> usize {
        self.entries.iter().filter(|e| e.kind == kind).count()
    }

    /// Number of sections, without decoding any of them.
    pub fn section_count(&self) -> usize {
        self.count_of(ChunkKind::Section)
    }

    /// Which kind of document this file holds.
    ///
    /// Reading it costs the header and nothing else, so a caller can pick a
    /// decoder before deciding whether to pay for any chunk.
    pub fn profile(&self) -> Profile {
        self.header.profile
    }

    /// Number of worksheets, without decoding any of them.
    pub fn sheet_count(&self) -> usize {
        self.count_of(ChunkKind::Sheet)
    }

    /// The sheet names and defined names, without decoding any sheet.
    ///
    /// Empty for a file that holds no workbook directory, which is every file
    /// written under the document profile.
    pub fn workbook_directory(&self) -> Result<(Vec<String>, Vec<DefinedName>), AdfError> {
        let Some(bytes) = self.chunk(ChunkKind::Workbook, 0) else {
            return Ok((Vec::new(), Vec::new()));
        };
        codec::decode_workbook(bytes, &self.strings()?)
    }

    /// Decode one worksheet. The spreadsheet counterpart of [`Self::section`],
    /// and cheap for the same reason: header, table, heap, one chunk.
    pub fn sheet(&self, index: u32) -> Result<Sheet, AdfError> {
        let heap = self.strings()?;
        let bytes = self
            .chunk(ChunkKind::Sheet, index)
            .ok_or(AdfError::MissingChunk(ChunkKind::Sheet))?;
        let mut sheet = codec::decode_sheet(bytes, &heap)?;
        let mut names: Option<Vec<String>> = None;
        // Cell edits are gathered and merged in one pass; see Sheet::apply_batch.
        let mut pending = std::collections::BTreeMap::new();
        for operation in self.oplog()?.ops() {
            if let super::oplog::Change::Structure {
                sheet: target,
                edit,
                restore,
                layout,
            } = &operation.change
            {
                edit.validate()
                    .map_err(|_| AdfError::Malformed("structural operation exceeds bounds"))?;
                if *target as usize >= self.sheet_count() {
                    return Err(AdfError::Malformed(
                        "structural operation names a missing worksheet",
                    ));
                }
                if let Some(layout) = layout {
                    layout
                        .validate(*edit)
                        .map_err(|_| AdfError::Malformed("structural layout does not fit its edit"))?;
                }
                sheet.apply_batch(&mut pending);
                let target_name = self.sheet_name(*target, &mut names, &sheet.name, index)?;
                sheet.apply_structure(*target == index, &target_name, *edit);
                if let (Some(layout), true) = (layout, *target == index) {
                    sheet
                        .apply_layout(*edit, layout)
                        .map_err(|_| AdfError::Malformed("structural layout does not apply to its sheet"))?;
                }
                for (to, cell) in restore {
                    if cell.row >= 1_048_576 || cell.column >= 16_384 {
                        return Err(AdfError::Malformed(
                            "restored cell exceeds worksheet bounds",
                        ));
                    }
                    if *to == index {
                        pending.insert((cell.row, cell.column), Some(cell.clone()));
                    }
                }
            }
            if let super::oplog::Change::MergeCells {
                sheet: target,
                range,
                merge,
                restore,
            } = &operation.change
            {
                if range.last_row >= 1_048_576
                    || range.last_column >= 16_384
                    || *target as usize >= self.sheet_count()
                {
                    return Err(AdfError::Malformed(
                        "merge operation exceeds workbook bounds",
                    ));
                }
                if *target == index {
                    // Covered cells are removed by the merge itself, so the
                    // pending edits must land first.
                    sheet.apply_batch(&mut pending);
                    match merge {
                        true => {
                            crate::sheet_edit::check_new_merge(&sheet, *range)
                                .map_err(|_| AdfError::Malformed("merge operation does not apply to its sheet"))?;
                            sheet.add_merge(*range);
                        }
                        false => {
                            sheet
                                .remove_merge(*range)
                                .map_err(|_| AdfError::Malformed("unmerge operation does not apply to its sheet"))?;
                            for (to, cell) in restore {
                                if *to == index {
                                    pending.insert((cell.row, cell.column), Some(cell.clone()));
                                }
                            }
                        }
                    }
                }
            }
            if let super::oplog::Change::ClearCell {
                sheet: target,
                row,
                column,
            } = &operation.change
            {
                if *row >= 1_048_576 || *column >= 16_384 || *target as usize >= self.sheet_count()
                {
                    return Err(AdfError::Malformed(
                        "clear-cell operation exceeds workbook bounds",
                    ));
                }
                if *target == index {
                    pending.insert((*row, *column), None);
                }
            }
            if let super::oplog::Change::SetCell {
                sheet: target,
                cell,
            } = &operation.change
            {
                if cell.row >= 1_048_576 || cell.column >= 16_384 {
                    return Err(AdfError::Malformed(
                        "cell operation exceeds worksheet bounds",
                    ));
                }
                if *target as usize >= self.sheet_count() {
                    return Err(AdfError::Malformed(
                        "cell operation names a missing worksheet",
                    ));
                }
                if *target == index {
                    pending.insert((cell.row, cell.column), Some(cell.clone()));
                }
            }
        }
        sheet.apply_batch(&mut pending);
        Ok(sheet)
    }

    /// The name of sheet `target`, for qualifying references during replay.
    fn sheet_name(
        &self,
        target: u32,
        cache: &mut Option<Vec<String>>,
        own_name: &str,
        own_index: u32,
    ) -> Result<String, AdfError> {
        if target == own_index {
            return Ok(own_name.to_string());
        }
        if cache.is_none() {
            *cache = Some(self.workbook_directory()?.0);
        }
        if let Some(name) = cache.as_ref().and_then(|n| n.get(target as usize)) {
            return Ok(name.clone());
        }
        // No directory chunk: read the name from the sheet's own chunk.
        let heap = self.strings()?;
        let bytes = self
            .chunk(ChunkKind::Sheet, target)
            .ok_or(AdfError::MissingChunk(ChunkKind::Sheet))?;
        Ok(codec::decode_sheet(bytes, &heap)?.name)
    }

    /// The whole workbook, every sheet decoded.
    pub fn workbook(&self) -> Result<Workbook, AdfError> {
        let (names, mut defined_names) = self.workbook_directory()?;
        for operation in self.oplog()?.ops() {
            if let super::oplog::Change::Structure { sheet, edit, .. } = &operation.change {
                let name = names.get(*sheet as usize).cloned().unwrap_or_default();
                for dn in &mut defined_names {
                    dn.refers_to = crate::sheet_edit::rewrite_defined_name(
                        &dn.refers_to,
                        dn.sheet == Some(*sheet),
                        &name,
                        *edit,
                    );
                }
            }
        }
        let mut sheets = Vec::with_capacity(self.sheet_count());
        for index in 0..self.sheet_count() as u32 {
            sheets.push(self.sheet(index)?);
        }
        Ok(Workbook {
            sheets,
            defined_names,
        })
    }

    /// The string heap.
    pub fn strings(&self) -> Result<StringHeap<'_>, AdfError> {
        let bytes = self
            .chunk(ChunkKind::Strings, 0)
            .ok_or(AdfError::MissingChunk(ChunkKind::Strings))?;
        StringHeap::parse(bytes)
    }

    /// Document metadata.
    pub fn meta(&self) -> Result<Meta, AdfError> {
        let heap = self.strings()?;
        let bytes = self
            .chunk(ChunkKind::Meta, 0)
            .ok_or(AdfError::MissingChunk(ChunkKind::Meta))?;
        codec::decode_meta(bytes, &heap)
    }

    /// Decode one section. This is the operation the format exists to make
    /// cheap: it touches the header, the table, the heap and one chunk.
    pub fn section(&self, index: u32) -> Result<Section, AdfError> {
        let heap = self.strings()?;
        let bytes = self
            .chunk(ChunkKind::Section, index)
            .ok_or(AdfError::MissingChunk(ChunkKind::Section))?;
        codec::decode_section(bytes, &heap)
    }

    /// Footnotes, if the document has any.
    pub fn footnotes(&self) -> Result<Vec<Footnote>, AdfError> {
        let Some(bytes) = self.chunk(ChunkKind::Footnotes, 0) else {
            return Ok(Vec::new());
        };
        codec::decode_footnotes(bytes, &self.strings()?)
    }

    /// One asset's bytes, borrowed straight out of the file when stored raw.
    pub fn asset_bytes(&self, index: u32) -> Option<&[u8]> {
        self.chunk(ChunkKind::Asset, index)
    }

    /// The asset directory.
    pub fn assets(&self) -> Result<Vec<Asset>, AdfError> {
        let Some(bytes) = self.chunk(ChunkKind::AssetTable, 0) else {
            return Ok(Vec::new());
        };
        let heap = self.strings()?;
        let mut reader = Reader::new(bytes);
        let count = reader.count()?;

        let mut assets = Vec::with_capacity(count.min(4096));
        for index in 0..count {
            let id = heap
                .get(reader.u32()?)
                .ok_or(AdfError::Malformed("asset id string missing"))?
                .to_string();
            let media_type = heap
                .get(reader.u32()?)
                .ok_or(AdfError::Malformed("asset media type missing"))?
                .to_string();
            let width = reader.u32()?;
            let height = reader.u32()?;
            let _stored_len = reader.u32()?;

            assets.push(Asset {
                id,
                media_type,
                bytes: self
                    .asset_bytes(index as u32)
                    .map(<[u8]>::to_vec)
                    .unwrap_or_default(),
                width,
                height,
            });
        }
        Ok(assets)
    }

    /// The provenance table, borrowed.
    pub fn provenance(&self) -> ProvenanceTable<'_> {
        ProvenanceTable::new(self.chunk(ChunkKind::Provenance, 0).unwrap_or(&[]))
    }

    /// The retrieval chunk table.
    pub fn retrieval_chunks(&self) -> Result<Vec<RetrievalChunk>, AdfError> {
        match self.chunk(ChunkKind::Retrieval, 0) {
            Some(bytes) => super::index::decode_chunks(bytes),
            None => Ok(Vec::new()),
        }
    }

    /// The embedding matrix, if one was stored.
    pub fn embeddings(&self) -> Option<Embeddings<'_>> {
        Embeddings::parse(self.chunk(ChunkKind::Embeddings, 0)?).ok()
    }

    /// The term index, if one was stored.
    pub fn term_index(&self) -> Option<TermIndex> {
        TermIndex::parse(self.chunk(ChunkKind::TermIndex, 0)?).ok()
    }

    /// The edit log.
    pub fn oplog(&self) -> Result<OpLog, AdfError> {
        if self.header.oplog_len == 0 {
            return Ok(OpLog::new());
        }
        let start = self.header.oplog_offset as usize;
        let end = start
            .checked_add(self.header.oplog_len as usize)
            .ok_or(AdfError::Truncated)?;
        let bytes = self.bytes.get(start..end).ok_or(AdfError::Truncated)?;
        OpLog::parse(bytes)
    }

    /// Full-text search over the embedded term index.
    ///
    /// Returns retrieval chunks with their text, so a caller gets something it
    /// can cite rather than a list of ids it has to resolve itself.
    pub fn search(&self, query: &str) -> Result<Vec<(RetrievalChunk, String)>, AdfError> {
        if !self.index_matches_content()? {
            // Appended operations do not rewrite the snapshot index. Build a
            // current index for this query instead of returning deleted text.
            let current = if self.profile() == Profile::Spreadsheet {
                super::AdfWriter::new().write_workbook(
                    &self.workbook()?,
                    &self.to_semantic()?,
                    "adf",
                )
            } else {
                super::AdfWriter::new().write(&self.to_semantic()?, "adf")
            };
            return AdfDoc::open(&current)?.search(query);
        }
        let Some(index) = self.term_index() else {
            return Ok(Vec::new());
        };
        let heap = self.strings()?;
        let chunks = self.retrieval_chunks()?;

        Ok(index
            .search_all(query)
            .into_iter()
            .filter_map(|id| {
                let chunk = chunks.get(id as usize)?;
                let text = heap.get(chunk.text)?;
                Some((chunk.clone(), text.to_string()))
            })
            .collect())
    }

    /// Semantic search, when the document carries embeddings.
    pub fn search_similar(
        &self,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<(RetrievalChunk, String, f32)>, AdfError> {
        if !self.index_matches_content()? {
            return Err(AdfError::Malformed(
                "embeddings are stale after document edits",
            ));
        }
        let Some(embeddings) = self.embeddings() else {
            return Ok(Vec::new());
        };
        let heap = self.strings()?;
        let chunks = self.retrieval_chunks()?;

        Ok(embeddings
            .search(query, limit)
            .into_iter()
            .filter_map(|(id, score)| {
                let chunk = chunks.get(id)?;
                let text = heap.get(chunk.text)?;
                Some((chunk.clone(), text.to_string(), score))
            })
            .collect())
    }

    /// Whether the persisted index still describes the current block content.
    fn index_matches_content(&self) -> Result<bool, AdfError> {
        let log = self.oplog()?;
        if self.profile() == Profile::Spreadsheet {
            return Ok(!log.ops().any(|op| {
                matches!(
                    op.change,
                    super::oplog::Change::SetCell { .. }
                        | super::oplog::Change::ClearCell { .. }
                        | super::oplog::Change::Structure { .. }
                        | super::oplog::Change::MergeCells { .. }
                )
            }));
        }
        if log.is_empty() || self.profile() != Profile::Document {
            return Ok(true);
        }
        let snapshot = if self.section_count() == 0 {
            Vec::new()
        } else {
            self.section(0)?.blocks
        };
        let current = log.materialize(super::oplog::OpId::ROOT);
        let encode = |blocks: &[crate::doc::Block]| {
            serde_json::to_vec(blocks)
                .map_err(|_| AdfError::Malformed("block content cannot be serialized"))
        };
        Ok(encode(&snapshot)? == encode(&current)?)
    }

    /// Decode the whole document.
    ///
    /// The escape hatch for callers that genuinely want everything — export,
    /// conversion, a full-text pass. Everything above exists so that this is
    /// not the only option.
    pub fn to_semantic(&self) -> Result<SemanticDoc, AdfError> {
        let meta = self.meta()?;
        let mut document = SemanticDoc {
            title: meta.title,
            author: meta.author,
            subject: meta.subject,
            creator: meta.creator,
            created: meta.created,
            modified: meta.modified,
            sections: Vec::with_capacity(self.section_count()),
            footnotes: self.footnotes()?,
            assets: self.assets()?,
        };
        for index in 0..self.section_count() as u32 {
            document.sections.push(self.section(index)?);
        }

        // A workbook stores cells, not sections. Rendering them here is what
        // lets Markdown output, chunking and typesetting work on a spreadsheet
        // without any of them knowing the profile exists. Sections written
        // alongside sheets, if a future writer emits both, are kept ahead of
        // the rendered ones rather than replaced by them.
        for index in 0..self.sheet_count() as u32 {
            let sheet = self.sheet(index)?;
            // A sheet the author hid stays in the file and out of the text,
            // exactly as the readers of the source formats have always
            // treated one. It is reachable through `sheet()` and `workbook()`,
            // which are asking a different question.
            if sheet.hidden {
                continue;
            }
            document.sections.push(sheet.to_section());
        }

        // The current block log addresses the first section. It must be
        // replayed by every consumer, not just the reader's export path.
        // Other sections and typed workbook cells retain their snapshot.
        let log = self.oplog()?;
        if !log.is_empty() && self.profile() == Profile::Document {
            let blocks = log.materialize(super::oplog::OpId::ROOT);
            match document.sections.first_mut() {
                Some(section) => section.blocks = blocks,
                None => document.sections.push(Section {
                    blocks,
                    ..Section::default()
                }),
            }
        }

        Ok(document)
    }
}
