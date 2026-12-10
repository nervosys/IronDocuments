// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading ADF files.
//!
//! [`AdfDoc`] borrows the file rather than owning it, so the caller decides
//! whether the bytes came from a read, a memory map or a network buffer. Opening
//! parses the header and the chunk table and nothing else — for a large
//! document that is a few kilobytes regardless of its size — and every accessor
//! decodes only the chunk it was asked for.

use std::collections::{BTreeMap, HashMap};

use crate::cell_style::{StyleError, StyleTable, resolve_look};
use crate::doc::{Asset, Footnote, Section, SemanticDoc};
use crate::sheet::{DefinedName, Sheet, Workbook};
use crate::sheet_edit::{MAX_COLUMNS, MAX_ROWS};

use super::codec::{self, Meta, StringHeap};
use super::index::{Embeddings, RetrievalChunk, TermIndex};
use super::oplog::{Change, OpLog};
use super::provenance::ProvenanceTable;
use super::wire::Reader;
use super::{
    AdfError, ChunkEntry, ChunkKind, ENTRY_LEN, FLAG_FOOTER, FOOTER_LEN, Header, Profile,
    file_footer, footer_offset,
};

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

/// Decoded search data for running several queries against one stored index.
struct StoredSearch<'a> {
    index: TermIndex,
    heap: StringHeap<'a>,
    chunks: Vec<RetrievalChunk>,
}

impl<'a> StoredSearch<'a> {
    fn hits(&self, query: &str) -> impl Iterator<Item = (&RetrievalChunk, &'a str)> {
        self.index.search_all(query).into_iter().filter_map(|id| {
            let chunk = self.chunks.get(id as usize)?;
            Some((chunk, self.heap.get(chunk.text)?))
        })
    }
}

impl<'a> AdfDoc<'a> {
    /// Whether `bytes` looks like an ADF document.
    pub fn sniff(bytes: &[u8]) -> bool {
        bytes.starts_with(&super::MAGIC)
    }

    /// Open a document and verify its integrity.
    ///
    /// Opening checks the header, the chunk table and op-log bounds, the content
    /// hash of every chunk, and the op-log footer. It does not decode sections
    /// or the op log, so the cost is one pass over the chunk bytes rather than a
    /// decode of any content. A damaged or truncated file is refused here with
    /// the part that failed named.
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
        document.verify_stored()?;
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
            // The hash covers the uncompressed bytes, so it also catches damage
            // that inflates without error.
            if super::sha256::sha256_u64(&payload) != entry.hash {
                return Err(AdfError::ChunkChecksum {
                    kind: entry.kind,
                    id: entry.id,
                });
            }
            self.inflated
                .insert((entry.kind.to_u16(), entry.id), payload);
        }
        Ok(())
    }

    /// The checks [`Self::inflate_all`] does not make: the content hash of each
    /// stored chunk, then the op-log region and its footer.
    fn verify_stored(&self) -> Result<(), AdfError> {
        for entry in &self.entries {
            if entry.is_compressed() {
                continue;
            }
            let start = entry.offset as usize;
            let raw = self
                .bytes
                .get(start..start + entry.len as usize)
                .ok_or(AdfError::Truncated)?;
            if super::sha256::sha256_u64(raw) != entry.hash {
                return Err(AdfError::ChunkChecksum {
                    kind: entry.kind,
                    id: entry.id,
                });
            }
        }
        self.verify_footer()
    }

    /// The op log must lie inside the file. When the header sets the footer
    /// flag, the footer must match the chunk table and log it covers.
    fn verify_footer(&self) -> Result<(), AdfError> {
        if self.header.oplog_len > 0 {
            let start = self.header.oplog_offset as usize;
            let end = start
                .checked_add(self.header.oplog_len as usize)
                .ok_or(AdfError::Truncated)?;
            self.bytes.get(start..end).ok_or(AdfError::Truncated)?;
        }
        if self.header.flags & FLAG_FOOTER == 0 {
            return Ok(());
        }
        let at =
            footer_offset(&self.header).ok_or(AdfError::Malformed("footer offset overflows"))?;
        let footer_end = at.checked_add(FOOTER_LEN).ok_or(AdfError::Truncated)?;
        let footer = self.bytes.get(at..footer_end).ok_or(AdfError::Truncated)?;
        let table = self.header.chunk_table_offset as usize;
        let covered = self.bytes.get(table..at).ok_or(AdfError::Truncated)?;
        if footer != file_footer(covered) {
            return Err(AdfError::FooterChecksum);
        }
        Ok(())
    }

    /// Whether the chunk table and op log are protected by a footer. A file
    /// written before the footer existed returns `false`: its table and log
    /// decode, but their bytes cannot be checked.
    pub fn is_checksummed(&self) -> bool {
        self.header.flags & FLAG_FOOTER != 0
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn doc_id(&self) -> [u8; 16] {
        self.header.doc_id
    }

    /// Lowercase 32-character hex representation of this document's lineage ID.
    pub fn doc_id_hex(&self) -> String {
        let mut out = String::with_capacity(32);
        for byte in self.header.doc_id {
            use std::fmt::Write;
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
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

    /// Number of worksheets. Without decoding any sheet, unless the log adds or
    /// removes one: then the count is the replayed workbook's.
    pub fn sheet_count(&self) -> usize {
        match self.oplog() {
            Ok(log) if log.has_sheet_structure() => match self.workbook() {
                Ok(book) => book.sheets.len(),
                Err(_) => self.count_of(ChunkKind::Sheet),
            },
            _ => self.count_of(ChunkKind::Sheet),
        }
    }

    /// The sheet names and defined names, without decoding any sheet.
    ///
    /// Empty for a file that holds no workbook directory, which is every file
    /// written under the document profile.
    pub fn workbook_directory(&self) -> Result<(Vec<String>, Vec<DefinedName>), AdfError> {
        let (names, defined, _) = self.workbook_directory_with_flags()?;
        Ok((names, defined))
    }

    fn workbook_directory_with_flags(
        &self,
    ) -> Result<(Vec<String>, Vec<DefinedName>, bool), AdfError> {
        let Some(bytes) = self.chunk(ChunkKind::Workbook, 0) else {
            return Ok((Vec::new(), Vec::new(), false));
        };
        codec::decode_workbook_with_flags(bytes, &self.strings()?)
    }

    /// One worksheet with the log replayed onto it. The spreadsheet counterpart
    /// of [`Self::section`], and cheap for the same reason: header, table, heap,
    /// the sheet's own chunk and the log.
    pub fn sheet(&self, index: u32) -> Result<Sheet, AdfError> {
        let heap = self.strings()?;
        let log = self.oplog()?;
        if log.has_sheet_structure() || log.carries_looks() {
            // A sheet edit moves the positions of later sheets, and a logged look
            // is interned into the workbook's table, which only the workbook
            // replay returns. Either way the sheet is found in the replayed workbook.
            return self
                .workbook()?
                .sheets
                .into_iter()
                .nth(index as usize)
                .ok_or(AdfError::MissingChunk(ChunkKind::Sheet));
        }
        let mut base = self.base_sheet(index, &heap)?;
        super::styles::load_sheet_into(self, index as usize, &mut base)?;
        let mut names: Option<Vec<String>> = None;
        // A log with no look interns nothing, so the table is not kept.
        replay_sheet(
            base,
            index,
            self.sheet_count(),
            &mut |target| self.sheet_name(target, &mut names, &heap),
            &log,
            &mut StyleTable::default(),
        )
    }

    /// One worksheet as its own chunk stores it, before any logged edit.
    fn base_sheet(&self, index: u32, heap: &StringHeap<'_>) -> Result<Sheet, AdfError> {
        let bytes = self
            .chunk(ChunkKind::Sheet, index)
            .ok_or(AdfError::MissingChunk(ChunkKind::Sheet))?;
        codec::decode_sheet(bytes, heap)
    }

    /// The name of sheet `target`, for qualifying references during replay.
    fn sheet_name(
        &self,
        target: u32,
        cache: &mut Option<Vec<String>>,
        heap: &StringHeap<'_>,
    ) -> Result<String, AdfError> {
        if cache.is_none() {
            *cache = Some(self.workbook_directory()?.0);
        }
        if let Some(name) = cache.as_ref().and_then(|n| n.get(target as usize)) {
            return Ok(name.clone());
        }
        // No directory chunk: read the name from the sheet's own chunk.
        Ok(self.base_sheet(target, heap)?.name)
    }

    /// The workbook as the file's chunks hold it, before the log is replayed.
    ///
    /// Opening replays the log onto this with [`replay_workbook`]. A caller that
    /// merges another log into an open workbook starts from the same place, so
    /// the two cannot disagree about the base.
    pub fn base_workbook(&self) -> Result<Workbook, AdfError> {
        let (_, defined_names, date_1904) = self.workbook_directory_with_flags()?;
        let heap = self.strings()?;
        let stored = self.count_of(ChunkKind::Sheet);
        let mut sheets = Vec::with_capacity(stored);
        for index in 0..stored as u32 {
            sheets.push(self.base_sheet(index, &heap)?);
        }
        let mut workbook = Workbook {
            styles: Default::default(),
            sheets,
            defined_names,
            // The ADF workbook directory does not carry import notes; see the
            // note on `Workbook::import_notes`.
            import_notes: Vec::new(),
            date_1904,
        };
        // The styles are part of the base, as the cells are: a file without
        // styles leaves the workbook as it was built above.
        super::styles::load_into(self, &mut workbook)?;
        Ok(workbook)
    }

    /// The whole workbook, every sheet decoded and the log replayed.
    pub fn workbook(&self) -> Result<Workbook, AdfError> {
        replay_workbook(self.base_workbook()?, &self.oplog()?)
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

    /// Exact original PDF bytes for an annotation overlay.
    pub fn pdf_source(&self) -> Result<Option<&[u8]>, AdfError> {
        let count = self.count_of(ChunkKind::PdfSource);
        if count == 0 {
            return Ok(None);
        }
        if count != 1
            || self.profile() != Profile::Document
            || self.header.version_minor < super::MINOR_WITH_PDF_OVERLAY
        {
            return Err(AdfError::Malformed(
                "invalid PDF overlay profile, version or source count",
            ));
        }
        self.chunk(ChunkKind::PdfSource, 0)
            .map(Some)
            .ok_or(AdfError::Malformed("invalid PDF source chunk ID"))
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
        let log = OpLog::parse(bytes)?;
        if log.has_pdf_annotations() && self.pdf_source()?.is_none() {
            return Err(AdfError::Malformed(
                "PDF annotations require an embedded PDF source",
            ));
        }
        Ok(log)
    }

    /// Full-text search over the embedded term index.
    ///
    /// Returns retrieval chunks with their text, so a caller gets something it
    /// can cite rather than a list of ids it has to resolve itself.
    pub fn search(&self, query: &str) -> Result<Vec<(RetrievalChunk, String)>, AdfError> {
        if let Some(current) = self.current_index_file()? {
            return AdfDoc::open(&current)?.search(query);
        }
        let Some(search) = self.stored_search()? else {
            return Ok(Vec::new());
        };
        Ok(search
            .hits(query)
            .map(|(chunk, text)| (chunk.clone(), text.to_string()))
            .collect())
    }

    /// Decode the stored search data. Callers select a current or rebuilt index
    /// before using it.
    fn stored_search(&self) -> Result<Option<StoredSearch<'_>>, AdfError> {
        let Some(index) = self.term_index() else {
            return Ok(None);
        };
        Ok(Some(StoredSearch {
            index,
            heap: self.strings()?,
            chunks: self.retrieval_chunks()?,
        }))
    }

    /// Text matches from a current or rebuilt index, sorted for comparison.
    /// Only the matched strings are borrowed after the decoded index is dropped.
    pub(crate) fn stored_search_texts(
        &self,
        queries: &[String],
    ) -> Result<Vec<Vec<&str>>, AdfError> {
        let search = self.stored_search()?;
        Ok(queries
            .iter()
            .map(|query| {
                let mut texts: Vec<_> = search
                    .iter()
                    .flat_map(|search| search.hits(query))
                    .map(|(_, text)| text)
                    .collect();
                texts.sort_unstable();
                texts
            })
            .collect())
    }

    /// A freshly written file whose term index matches the current content,
    /// when this document's own index is stale. `None` when the stored index
    /// already answers for the current content.
    ///
    /// Appended operations do not rewrite the snapshot index, so searching a
    /// stale document goes through this file. A caller that searches many times
    /// should build it once and search the returned file, which answers exactly
    /// as [`AdfDoc::search`] would.
    pub fn current_index_file(&self) -> Result<Option<Vec<u8>>, AdfError> {
        if self.index_matches_content()? {
            return Ok(None);
        }
        let semantic = self.to_semantic()?;
        let workbook = match self.profile() {
            Profile::Spreadsheet => Some(self.workbook()?),
            _ => None,
        };
        Ok(Some(self.rebuilt_index_file(&semantic, workbook.as_ref())))
    }

    /// The file a stale term index is rebuilt into, from a semantic view and,
    /// for a workbook, the replayed workbook the caller already holds. Callers
    /// that search several times reuse both instead of decoding them again.
    pub fn rebuilt_index_file(
        &self,
        semantic: &SemanticDoc,
        workbook: Option<&Workbook>,
    ) -> Vec<u8> {
        match workbook {
            Some(workbook) => super::AdfWriter::new().write_workbook(workbook, semantic, "adf"),
            None => super::AdfWriter::new().write(semantic, "adf"),
        }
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
    pub fn index_matches_content(&self) -> Result<bool, AdfError> {
        let log = self.oplog()?;
        if self.profile() == Profile::Spreadsheet {
            return Ok(!log.ops().any(|op| {
                matches!(
                    op.change,
                    super::oplog::Change::SetCell { .. }
                        | super::oplog::Change::ClearCell { .. }
                        | super::oplog::Change::Structure { .. }
                        | super::oplog::Change::MergeCells { .. }
                        | super::oplog::Change::SheetStructure { .. }
                        | super::oplog::Change::SetStyle { .. }
                )
            }));
        }
        if log.is_empty() || self.profile() != Profile::Document {
            return Ok(true);
        }
        if log.has_slide_structure() || log.has_notebook_structure() {
            return Ok(false);
        }
        let encode = |blocks: &[crate::doc::Block]| {
            serde_json::to_vec(blocks)
                .map_err(|_| AdfError::Malformed("block content cannot be serialized"))
        };
        // Every section the log addresses must still match its snapshot. A
        // section the log does not address keeps its snapshot by definition.
        for (section, live) in log.sections_with_ids() {
            let snapshot = if (section as usize) < self.section_count() {
                self.section(section)?.blocks
            } else {
                Vec::new()
            };
            let current: Vec<crate::doc::Block> =
                live.into_iter().map(|(_, block)| block).collect();
            if encode(&snapshot)? != encode(&current)? {
                return Ok(false);
            }
        }
        Ok(true)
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

        // The block log addresses every prose section it holds blocks for. It
        // must be replayed by every consumer, not just the reader's export path.
        // A section the log does not address keeps its snapshot, and so do
        // typed workbook cells.
        let log = self.oplog()?;
        if let Some(base) = crate::notebook::Notebook::from_sections(&document.sections)
            .map_err(AdfError::Malformed)?
        {
            if self.profile() != Profile::Document
                || self.header.version_minor < super::MINOR_WITH_NOTEBOOKS
            {
                return Err(AdfError::Malformed("invalid notebook profile or version"));
            }
            base.replay(&log).materialize(&mut document, &log);
            return Ok(document);
        }
        if log.has_notebook_structure() {
            return Err(AdfError::Malformed("notebook edit without a notebook"));
        }
        if !log.is_empty() && self.profile() == Profile::Document {
            if !document.sections.is_empty()
                && document
                    .sections
                    .iter()
                    .all(|s| s.kind == crate::doc::SectionKind::Slide)
                && log.has_slide_structure()
            {
                let mut slide_log = log;
                slide_log.set_slide_base(
                    document
                        .sections
                        .iter()
                        .map(|section| {
                            let mut notes = String::new();
                            for block in &section.notes {
                                crate::doc::block_text_into(block, &mut notes);
                            }
                            crate::slides::SlideMeta {
                                title: section.title.clone(),
                                notes: notes.trim().to_string(),
                            }
                        })
                        .collect(),
                );
                let mut blocks: std::collections::HashMap<u32, Vec<crate::doc::Block>> = slide_log
                    .sections_with_ids()
                    .into_iter()
                    .map(|(section, list)| {
                        (section, list.into_iter().map(|(_, block)| block).collect())
                    })
                    .collect();
                let template = document.sections.first().cloned().unwrap_or_default();
                let mut originals: Vec<Option<Section>> =
                    document.sections.drain(..).map(Some).collect();
                document.sections = slide_log
                    .slides()
                    .into_iter()
                    .map(|slide| {
                        let mut section = originals
                            .get_mut(slide.id as usize)
                            .and_then(Option::take)
                            .unwrap_or_else(|| Section {
                                blocks: Vec::new(),
                                notes: Vec::new(),
                                title: None,
                                ..template.clone()
                            });
                        if let Some(list) = blocks.remove(&slide.id) {
                            section.blocks = list;
                        }
                        section.title = slide.title;
                        section.notes = slide
                            .notes
                            .lines()
                            .filter(|line| !line.trim().is_empty())
                            .map(crate::doc::Block::paragraph)
                            .collect();
                        section
                    })
                    .collect();
                return Ok(document);
            }
            for (section, live) in log.sections_with_ids() {
                let blocks: Vec<crate::doc::Block> =
                    live.into_iter().map(|(_, block)| block).collect();
                match section {
                    0 => match document.sections.first_mut() {
                        Some(first) => first.blocks = blocks,
                        None => document.sections.push(Section {
                            blocks,
                            ..Section::default()
                        }),
                    },
                    later => {
                        if let Some(target) = document.sections.get_mut(later as usize) {
                            target.blocks = blocks;
                        }
                    }
                }
            }
        }

        Ok(document)
    }
}

/// A look that cannot be interned into the table is a malformed log: the edit
/// that wrote it was accepted under the same cap.
fn look_refused(_: StyleError) -> AdfError {
    AdfError::Malformed("a cell look does not fit the style table")
}

/// Replay `log` onto a base workbook, the way opening an ADF file does.
///
/// This is the one replay. [`AdfDoc::workbook`] and the reader's merge both call
/// it, so a merged workbook is what reopening the merged file gives. The result
/// is a function of `base` and of the set of operations in `log`, which is
/// applied in id order; the order a replica received them in does not matter.
///
/// An error means the log is malformed: out of bounds, or naming a missing
/// sheet. Two edits that conflicted are not an error; see [`replay_sheet`].
pub fn replay_workbook(base: Workbook, log: &OpLog) -> Result<Workbook, AdfError> {
    if !log.has_sheet_structure() {
        return replay_sheets(base, log);
    }
    // A sheet edit changes which sheet each position names, so the log is replayed
    // in runs between sheet edits. Each run is replayed as above, on the workbook
    // the earlier runs produced, and each sheet edit is applied at its place in
    // id order. An edit that cannot apply is skipped: every replica skips the same
    // one, as it skips a merge that overlaps another, so the replay still converges.
    let mut book = base;
    let mut run = OpLog::new();
    for operation in log.ops() {
        match &operation.change {
            Change::SheetStructure { edit, restore } => {
                book = replay_sheets(book, &run)?;
                run = OpLog::new();
                let _ = book.apply_sheet_edit(edit, restore);
            }
            _ => run.apply(operation.clone()),
        }
    }
    replay_sheets(book, &run)
}

/// The replay of a log that holds no sheet edit, onto the sheets of `base`.
fn replay_sheets(base: Workbook, log: &OpLog) -> Result<Workbook, AdfError> {
    let names: Vec<String> = base.sheets.iter().map(|sheet| sheet.name.clone()).collect();
    let Workbook {
        sheets: bases,
        mut defined_names,
        mut styles,
        date_1904,
        ..
    } = base;
    for operation in log.ops() {
        if let Change::Structure { sheet, edit, .. } = &operation.change {
            let name = names.get(*sheet as usize).cloned().unwrap_or_default();
            for defined in &mut defined_names {
                defined.refers_to = crate::sheet_edit::rewrite_defined_name(
                    &defined.refers_to,
                    defined.sheet == Some(*sheet),
                    &name,
                    *edit,
                );
            }
        }
    }
    let count = bases.len();
    let mut sheets = Vec::with_capacity(count);
    for (index, base) in bases.into_iter().enumerate() {
        sheets.push(replay_sheet(
            base,
            index as u32,
            count,
            &mut |target| {
                names
                    .get(target as usize)
                    .cloned()
                    .ok_or(AdfError::Malformed(
                        "structural operation names a missing worksheet",
                    ))
            },
            log,
            &mut styles,
        )?);
    }
    Ok(Workbook {
        styles,
        sheets,
        defined_names,
        import_notes: Vec::new(),
        date_1904,
    })
}

/// Replay `log` onto worksheet `index`, whose base is `sheet`.
///
/// `names` resolves the name of another sheet. A structural edit on another
/// sheet still rewrites this sheet's formulas, so the name is needed even when
/// no cell here moves. Only operations addressed to this sheet change its cells,
/// merges and layout.
///
/// # Conflicts
///
/// Replay is the log in id order, so two edits made concurrently on different
/// replicas meet here in that order, and each is applied as it was authored, at
/// the coordinates it names. There is no operational transform:
///
/// * A cell edit is not moved by a structural edit that sorts before it. After
///   an insert at row 1, a `SetCell` authored at row 2 lands at row 2, on top of
///   whatever the insert moved there.
/// * A merge that overlaps a merge already in place is not applied, and neither
///   is an unmerge of a merge that is no longer there. Both are preconditions of
///   this sheet alone, which every replica computes identically, so every
///   replica skips the same operation.
/// * A layout (row heights, column widths, hidden rows or columns, frozen pane)
///   that no longer fits the sheet is not applied. The structural edit itself is.
/// * Cells that an insert pushes past the worksheet limit are dropped.
///
/// Malformed operations (out of bounds, failing validation, naming a missing
/// sheet) are still errors, because no replica can produce them.
pub(crate) fn replay_sheet(
    mut sheet: Sheet,
    index: u32,
    sheet_count: usize,
    names: &mut dyn FnMut(u32) -> Result<String, AdfError>,
    log: &OpLog,
    styles: &mut StyleTable,
) -> Result<Sheet, AdfError> {
    // Cell edits are gathered and merged in one pass; see Sheet::apply_batch.
    // A structural edit or merge must see the cells before it, so pending edits
    // are flushed before each one.
    let mut pending = BTreeMap::new();
    for operation in log.ops() {
        match &operation.change {
            Change::Structure {
                sheet: target,
                edit,
                restore,
                restore_looks,
                layout,
            } => {
                edit.validate()
                    .map_err(|_| AdfError::Malformed("structural operation exceeds bounds"))?;
                if *target as usize >= sheet_count {
                    return Err(AdfError::Malformed(
                        "structural operation names a missing worksheet",
                    ));
                }
                if let Some(layout) = layout {
                    layout.validate(*edit).map_err(|_| {
                        AdfError::Malformed("structural layout does not fit its edit")
                    })?;
                }
                sheet.apply_batch(&mut pending);
                let target_name = if *target == index {
                    sheet.name.clone()
                } else {
                    names(*target)?
                };
                sheet.apply_structure(*target == index, &target_name, *edit);
                if *target == index {
                    sheet
                        .cells
                        .retain(|cell| cell.row < MAX_ROWS && cell.column < MAX_COLUMNS);
                    if let Some(layout) = layout {
                        // Refused only when a concurrent edit changed what the
                        // layout expects; the refusal is the same on every replica.
                        let resolved = layout.resolved(styles).map_err(look_refused)?;
                        let _ = sheet.apply_layout(*edit, &resolved);
                    }
                }
                for (position, (to, cell)) in restore.iter().enumerate() {
                    if cell.row >= MAX_ROWS || cell.column >= MAX_COLUMNS {
                        return Err(AdfError::Malformed(
                            "restored cell exceeds worksheet bounds",
                        ));
                    }
                    if *to == index {
                        let look = restore_looks.get(position).and_then(Option::as_ref);
                        let mut cell = cell.clone();
                        cell.style = resolve_look(styles, look).map_err(look_refused)?;
                        pending.insert((cell.row, cell.column), Some(cell));
                    }
                }
            }
            Change::MergeCells {
                sheet: target,
                range,
                merge,
                restore,
                restore_looks,
            } => {
                if range.last_row >= MAX_ROWS
                    || range.last_column >= MAX_COLUMNS
                    || *target as usize >= sheet_count
                {
                    return Err(AdfError::Malformed(
                        "merge operation exceeds workbook bounds",
                    ));
                }
                if *target == index {
                    // Covered cells are removed by the merge itself, so the
                    // pending edits must land first.
                    sheet.apply_batch(&mut pending);
                    if *merge {
                        if crate::sheet_edit::check_new_merge(&sheet, *range).is_ok() {
                            sheet.add_merge(*range);
                        }
                    } else if sheet.remove_merge(*range).is_ok() {
                        for (position, (to, cell)) in restore.iter().enumerate() {
                            if *to == index {
                                let look = restore_looks.get(position).and_then(Option::as_ref);
                                let mut cell = cell.clone();
                                cell.style = resolve_look(styles, look).map_err(look_refused)?;
                                pending.insert((cell.row, cell.column), Some(cell));
                            }
                        }
                    }
                }
            }
            Change::ClearCell {
                sheet: target,
                row,
                column,
            } => {
                if *row >= MAX_ROWS || *column >= MAX_COLUMNS || *target as usize >= sheet_count {
                    return Err(AdfError::Malformed(
                        "clear-cell operation exceeds workbook bounds",
                    ));
                }
                if *target == index {
                    pending.insert((*row, *column), None);
                }
            }
            Change::SetCell {
                sheet: target,
                cell,
                look,
            } => {
                if cell.row >= MAX_ROWS || cell.column >= MAX_COLUMNS {
                    return Err(AdfError::Malformed(
                        "cell operation exceeds worksheet bounds",
                    ));
                }
                if *target as usize >= sheet_count {
                    return Err(AdfError::Malformed(
                        "cell operation names a missing worksheet",
                    ));
                }
                if *target == index {
                    let mut cell = cell.clone();
                    cell.style = resolve_look(styles, look.as_ref()).map_err(look_refused)?;
                    pending.insert((cell.row, cell.column), Some(cell));
                }
            }
            Change::SetStyle {
                sheet: target,
                scope,
                look,
                restore,
            } => {
                if *target as usize >= sheet_count {
                    return Err(AdfError::Malformed(
                        "style operation names a missing worksheet",
                    ));
                }
                if *target == index {
                    // The style change reads and writes cells, so the pending
                    // edits land first.
                    sheet.apply_batch(&mut pending);
                    let entries = restore.as_deref().unwrap_or(&[]);
                    sheet
                        .apply_style(styles, scope, look.as_ref(), entries)
                        .map_err(|_| {
                            AdfError::Malformed("a style operation does not fit the worksheet")
                        })?;
                }
            }
            _ => {}
        }
    }
    sheet.apply_batch(&mut pending);
    Ok(sheet)
}
