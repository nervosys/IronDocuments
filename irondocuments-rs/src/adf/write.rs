// SPDX-License-Identifier: AGPL-3.0-or-later
//! Writing ADF files.
//!
//! Writing is a single forward pass: payloads are appended in order, each
//! recording where it landed, and the chunk table is written afterwards from
//! those recorded positions. That ordering is why the table lives at the end of
//! the file rather than the beginning — offsets are not known until the bytes
//! they point at have been written, and the alternative is either two passes or
//! a reserved gap that has to be guessed.

use crate::doc::SemanticDoc;
use crate::sheet::Workbook;

use super::codec::{self, StringTable};
use super::index::{self, RetrievalChunk, TermIndexBuilder};
use super::oplog::OpLog;
use super::provenance::{self, Provenance};
use super::styles;
use super::wire::Writer;
use crate::doc::holds_frame;

use super::{
    ChunkEntry, ChunkKind, Header, MINOR_WITH_COALESCING, MINOR_WITH_PROPOSALS,
    MINOR_WITH_SCHEMA3_RETRY, MINOR_WITH_SECTIONS, MINOR_WITHOUT_SECTIONS, Profile, VERSION_MAJOR,
    chunk_flags,
};

/// The minor a file needs for `log`: 23 when it holds table row or cell nodes,
/// 22 when it holds list item nodes, 21 when
/// it holds comments, 20 when it holds PDF annotations, 19 for notebook
/// structure, 18 when it holds a slide frame, 17 when it moves, hides or resizes a
/// worksheet, 16 when it edits slides, 15 when it holds the style base marker, 14
/// when the log adds, removes or renames a worksheet, 13 when it holds a
/// compaction record, 12 when it holds an undo
/// unit, 11 when it holds review-queue operations, 10 when it holds a schema-3
/// retry record, 9 when it holds blocks under a section parent (which a minor 8
/// reader would replay wrongly), and 8 otherwise, so most files keep their bytes.
fn minor_for(log: Option<&OpLog>) -> u16 {
    match log {
        Some(log) if log.has_table_cells() => super::MINOR_WITH_TABLE_CELLS,
        Some(log) if log.has_list_items() => super::MINOR_WITH_LIST_ITEMS,
        Some(log) if log.has_comments() => super::MINOR_WITH_COMMENTS,
        Some(log) if log.has_pdf_annotations() => super::MINOR_WITH_PDF_OVERLAY,
        Some(log) if log.has_notebook_structure() => super::MINOR_WITH_NOTEBOOKS,
        Some(log) if log.has_frames() => super::MINOR_WITH_FRAMES,
        Some(log) if log.has_sheet_layout() => super::MINOR_WITH_SHEET_LAYOUT,
        Some(log) if log.has_slide_structure() => super::MINOR_WITH_SLIDE_STRUCTURE,
        Some(log) if log.has_styles() => super::MINOR_WITH_STYLES,
        Some(log) if log.has_sheet_structure() => super::MINOR_WITH_SHEET_STRUCTURE,
        Some(log) if log.has_compaction() => super::MINOR_WITH_COMPACTION,
        Some(log) if log.has_coalescing() => MINOR_WITH_COALESCING,
        Some(log) if log.has_proposals() => MINOR_WITH_PROPOSALS,
        Some(log) if log.has_schema3_retry() => MINOR_WITH_SCHEMA3_RETRY,
        Some(log) if log.has_section_blocks() => MINOR_WITH_SECTIONS,
        _ => MINOR_WITHOUT_SECTIONS,
    }
}

/// Builds an ADF file.
#[derive(Debug, Default)]
pub struct AdfWriter {
    strings: StringTable,
    chunks: Vec<PendingChunk>,
    provenance: Vec<Provenance>,
    retrieval: Vec<RetrievalChunk>,
    terms: TermIndexBuilder,
    embeddings: Option<(usize, Vec<Vec<f32>>)>,
    oplog: Option<OpLog>,
    doc_id: [u8; 16],
    compress: bool,
    /// Set by whichever `write_*` entry point is used, so a caller cannot
    /// label a workbook as prose by forgetting a builder call.
    profile: Profile,
    /// Set when the written content holds a slide frame.
    frames: bool,
    notebook: bool,
}

#[derive(Debug)]
struct PendingChunk {
    kind: ChunkKind,
    id: u32,
    payload: Vec<u8>,
}

impl AdfWriter {
    pub fn new() -> AdfWriter {
        AdfWriter {
            // Deflate is on by default: block streams are highly repetitive and
            // the string heap even more so, and the crate already carries the
            // codec for PDF and ZIP.
            compress: true,
            ..AdfWriter::default()
        }
    }

    /// Turn compression off, for a file meant to be inspected by hand.
    pub fn uncompressed(mut self) -> AdfWriter {
        self.compress = false;
        self
    }

    /// Set the document's stable identity. Defaults to a hash of its content.
    pub fn with_doc_id(mut self, id: [u8; 16]) -> AdfWriter {
        self.doc_id = id;
        self
    }

    /// Attach an edit log.
    pub fn with_oplog(mut self, log: OpLog) -> AdfWriter {
        self.oplog = Some(log);
        self
    }

    /// Attach the exact PDF bytes that the annotation history is anchored to.
    pub(crate) fn with_pdf_source(mut self, bytes: &[u8]) -> Result<Self, crate::PdfError> {
        u32::try_from(bytes.len()).map_err(|_| {
            crate::PdfError::Unsupported("the original PDF exceeds the ADF chunk size limit".into())
        })?;
        self.chunks.push(PendingChunk {
            kind: ChunkKind::PdfSource,
            id: 0,
            payload: bytes.to_vec(),
        });
        Ok(self)
    }

    /// Attach embeddings, one row per retrieval chunk.
    pub fn with_embeddings(mut self, dim: usize, rows: Vec<Vec<f32>>) -> AdfWriter {
        self.embeddings = Some((dim, rows));
        self
    }

    /// Record where a block came from.
    pub fn add_provenance(&mut self, row: Provenance) {
        self.provenance.push(row);
    }

    /// Intern a source identifier — a path, URL or hash — for [`Provenance`].
    pub fn intern_source(&mut self, source: &str) -> u32 {
        self.strings.intern(source)
    }

    /// Encode a document, building the retrieval index as it goes.
    pub fn write(mut self, document: &SemanticDoc, source_format: &str) -> Vec<u8> {
        let meta = codec::encode_meta(document, source_format, &mut self.strings);
        self.chunks.push(PendingChunk {
            kind: ChunkKind::Meta,
            id: 0,
            payload: meta,
        });

        self.notebook = document
            .sections
            .iter()
            .any(|section| section.kind.is_notebook());
        self.frames = document
            .sections
            .iter()
            .any(|section| holds_frame(&section.blocks) || holds_frame(&section.notes));
        for (index, section) in document.sections.iter().enumerate() {
            let payload = codec::encode_section(section, &mut self.strings);
            self.chunks.push(PendingChunk {
                kind: ChunkKind::Section,
                id: index as u32,
                payload,
            });
            self.index_section(index as u32, section);
        }

        if !document.footnotes.is_empty() {
            let payload = codec::encode_footnotes(&document.footnotes, &mut self.strings);
            self.chunks.push(PendingChunk {
                kind: ChunkKind::Footnotes,
                id: 0,
                payload,
            });
        }

        self.write_assets(document);
        self.write_index_chunks();
        self.finish()
    }

    /// Encode a workbook, building a retrieval index over its rows.
    ///
    /// `metadata` supplies only the document-level fields — title, author,
    /// dates — which a workbook has as surely as a report does but which the
    /// sheets themselves do not carry.
    pub fn write_workbook(
        mut self,
        workbook: &Workbook,
        metadata: &SemanticDoc,
        source_format: &str,
    ) -> Vec<u8> {
        // Set here rather than by a builder call the caller might forget: a
        // file whose header says "prose" and whose chunks are sheets would be
        // readable only by accident.
        self.profile = Profile::Spreadsheet;

        let meta = codec::encode_meta(metadata, source_format, &mut self.strings);
        self.chunks.push(PendingChunk {
            kind: ChunkKind::Meta,
            id: 0,
            payload: meta,
        });

        let directory = codec::encode_workbook(workbook, &mut self.strings);
        self.chunks.push(PendingChunk {
            kind: ChunkKind::Workbook,
            id: 0,
            payload: directory,
        });

        for (index, sheet) in workbook.sheets.iter().enumerate() {
            let payload = codec::encode_sheet(sheet, &mut self.strings);
            self.chunks.push(PendingChunk {
                kind: ChunkKind::Sheet,
                id: index as u32,
                payload,
            });
            self.index_sheet(index as u32, sheet);
        }

        // A workbook with a style gets its style chunks and the base marker that
        // names them. One without keeps the marker out, so its bytes are the bytes
        // it had before styles were persisted.
        match styles::encode_workbook(workbook) {
            Some(encoded) => {
                let digest = encoded.digest();
                self.oplog
                    .get_or_insert_with(OpLog::new)
                    .set_style_base(Some(digest));
                self.chunks.push(PendingChunk {
                    kind: ChunkKind::Styles,
                    id: styles::TABLE_ID,
                    payload: encoded.table,
                });
                for (index, payload) in encoded.sheets {
                    self.chunks.push(PendingChunk {
                        kind: ChunkKind::Styles,
                        id: styles::sheet_chunk_id(index),
                        payload,
                    });
                }
            }
            None => {
                if let Some(log) = self.oplog.as_mut() {
                    log.set_style_base(None);
                }
            }
        }

        self.write_index_chunks();
        self.finish()
    }

    /// Split a sheet into retrieval chunks, one per used row.
    ///
    /// A row rather than a cell: `1783.5` on its own is not searchable text and
    /// not a citable answer, while the row it sits in carries its label and the
    /// figures beside it. `blocks` holds the row index, so a hit points back at
    /// a sheet and a row rather than at the workbook as a whole.
    fn index_sheet(&mut self, sheet: u32, worksheet: &crate::sheet::Sheet) {
        for (row, cells) in worksheet.rows() {
            let text = crate::sheet::row_text(cells);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }

            let chunk_id = self.retrieval.len() as u32;
            self.terms.add(chunk_id, text);
            let text_id = self.strings.intern(text);
            self.retrieval.push(RetrievalChunk {
                section: sheet,
                blocks: [row, row],
                page: 0,
                text: text_id,
            });
        }
    }

    /// Split a section into retrieval chunks, one per top-level block.
    ///
    /// Per block rather than per fixed token count: a block is already the
    /// unit an author chose and the unit a citation names, so chunk boundaries
    /// land where meaning changes instead of mid-sentence at token 512.
    fn index_section(&mut self, section: u32, doc_section: &crate::doc::Section) {
        for (index, block) in doc_section.blocks.iter().enumerate() {
            let mut text = String::new();
            crate::doc::block_text_into(block, &mut text);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }

            let chunk_id = self.retrieval.len() as u32;
            self.terms.add(chunk_id, text);
            let text_id = self.strings.intern(text);
            self.retrieval.push(RetrievalChunk {
                section,
                blocks: [index as u32, index as u32],
                page: 0,
                text: text_id,
            });
        }
    }

    fn write_assets(&mut self, document: &SemanticDoc) {
        if document.assets.is_empty() {
            return;
        }

        let mut table = Writer::new();
        table.usize(document.assets.len());
        for (index, asset) in document.assets.iter().enumerate() {
            table.u32(self.strings.intern(&asset.id));
            table.u32(self.strings.intern(&asset.media_type));
            table.u32(asset.width);
            table.u32(asset.height);
            table.u32(asset.bytes.len() as u32);

            // Asset bytes get their own chunk each, so a page showing one image
            // reads one image rather than the document's whole media library.
            self.chunks.push(PendingChunk {
                kind: ChunkKind::Asset,
                id: index as u32,
                payload: asset.bytes.clone(),
            });
        }
        self.chunks.push(PendingChunk {
            kind: ChunkKind::AssetTable,
            id: 0,
            payload: table.bytes,
        });
    }

    fn write_index_chunks(&mut self) {
        if !self.provenance.is_empty() {
            let payload = provenance::encode(&self.provenance);
            self.chunks.push(PendingChunk {
                kind: ChunkKind::Provenance,
                id: 0,
                payload,
            });
        }
        if !self.retrieval.is_empty() {
            let payload = index::encode_chunks(&self.retrieval);
            self.chunks.push(PendingChunk {
                kind: ChunkKind::Retrieval,
                id: 0,
                payload,
            });
        }
        if !self.terms.is_empty() {
            let payload = self.terms.encode();
            self.chunks.push(PendingChunk {
                kind: ChunkKind::TermIndex,
                id: 0,
                payload,
            });
        }
        if let Some((dim, rows)) = self.embeddings.take() {
            let payload = index::encode_embeddings(dim, &rows);
            self.chunks.push(PendingChunk {
                kind: ChunkKind::Embeddings,
                id: 0,
                payload,
            });
        }
    }

    /// Lay out the file: header, payloads, chunk table, op log.
    fn finish(mut self) -> Vec<u8> {
        // The string heap is written last of the content chunks but must be
        // first in the table's eyes, because every other chunk indexes into it.
        // Interning is finished by now, so this is the point it can be frozen.
        let strings = self.strings.encode();
        self.chunks.insert(
            0,
            PendingChunk {
                kind: ChunkKind::Strings,
                id: 0,
                payload: strings,
            },
        );

        let mut out = Writer::new();
        out.bytes.resize(super::HEADER_LEN, 0);

        let mut entries = Vec::with_capacity(self.chunks.len());
        for chunk in &self.chunks {
            out.pad_to_align();
            let offset = out.len() as u64;
            let raw_len = chunk.payload.len() as u32;
            let hash = super::sha256::sha256_u64(&chunk.payload);

            // Compression is per chunk and only kept when it wins. Asset bytes
            // are usually already-compressed JPEG or PNG, where deflate costs
            // time and adds bytes.
            let (bytes, flags) = match self.compress
                && chunk.kind != ChunkKind::PdfSource
                && chunk.payload.len() > 128
            {
                true => {
                    let deflated = miniz_oxide::deflate::compress_to_vec(&chunk.payload, 6);
                    if deflated.len() < chunk.payload.len() {
                        (deflated, chunk_flags::COMPRESSED)
                    } else {
                        (chunk.payload.clone(), 0)
                    }
                }
                false => (chunk.payload.clone(), 0),
            };

            out.raw(&bytes);
            entries.push(ChunkEntry {
                kind: chunk.kind,
                flags,
                id: chunk.id,
                offset,
                len: bytes.len() as u32,
                raw_len,
                hash,
            });
        }

        out.pad_to_align();
        let chunk_table_offset = out.len() as u64;
        for entry in &entries {
            entry.write(&mut out);
        }

        let log_bytes = match &self.oplog {
            Some(log) if !log.is_empty() => log.encode(),
            _ => Vec::new(),
        };

        // A document with no explicit identity gets one derived from its
        // content, so the same input twice is the same document rather than
        // two that merely look alike.
        if self.doc_id == [0u8; 16] {
            self.doc_id = super::sha256::sha256_16(&out.bytes[super::HEADER_LEN..]);
        }

        let mut header = Header {
            version_major: VERSION_MAJOR,
            version_minor: minor_for(self.oplog.as_ref()).max(
                if entries
                    .iter()
                    .any(|entry| entry.kind == ChunkKind::PdfSource)
                {
                    super::MINOR_WITH_PDF_OVERLAY
                } else if self.notebook {
                    super::MINOR_WITH_NOTEBOOKS
                } else if self.frames {
                    super::MINOR_WITH_FRAMES
                } else {
                    0
                },
            ),
            flags: 0,
            chunk_count: entries.len() as u32,
            chunk_table_offset,
            oplog_offset: 0,
            oplog_len: 0,
            doc_id: self.doc_id,
            profile: self.profile,
        };
        super::seal(&mut out.bytes, &mut header, &log_bytes);
        out.bytes
    }
}

/// Append operations to an existing file without rewriting it.
///
/// The op log is the last thing in the file precisely so that this is possible:
/// a one-word edit to a 500 MB document writes the bytes of that edit plus a
/// new header, not 500 MB.
pub fn append_ops(file: &mut Vec<u8>, log: &OpLog, _since: Option<super::oplog::OpId>) {
    let mut header = match Header::read(file) {
        Ok(header) => header,
        Err(_) => return,
    };
    let persisted = if header.oplog_len == 0 {
        OpLog::new()
    } else {
        let start = header.oplog_offset as usize;
        let Some(end) = start.checked_add(header.oplog_len as usize) else {
            return;
        };
        let Some(bytes) = file.get(start..end) else {
            return;
        };
        let Ok(persisted) = OpLog::parse(bytes) else {
            return;
        };
        persisted
    };
    let segment = log.encode_missing(&persisted);
    if segment.is_empty() {
        return;
    }

    // The new log is the old region followed by the segment. Everything from
    // the chunk table on is rebuilt by `seal`, which drops the old log and
    // footer, so the tail is written once and the layout has one definition.
    let mut region = if header.oplog_len == 0 {
        Vec::new()
    } else {
        let start = header.oplog_offset as usize;
        match file.get(start..start + header.oplog_len as usize) {
            Some(bytes) => bytes.to_vec(),
            None => return,
        }
    };
    region.extend_from_slice(&segment);

    let table_end = match (header.chunk_count as usize)
        .checked_mul(super::ENTRY_LEN)
        .and_then(|len| (header.chunk_table_offset as usize).checked_add(len))
    {
        Some(end) if end <= file.len() => end,
        _ => return,
    };
    file.truncate(table_end);
    header.version_minor = header.version_minor.max(minor_for(Some(log)));
    super::seal(file, &mut header, &region);
}
