// SPDX-License-Identifier: AGPL-3.0-or-later
//! ADF — the Agentic Document Format.
//!
//! Every other format this crate reads was designed for a word processor, a
//! printer or a browser. ADF is designed for an agent, and the difference shows
//! up in four places:
//!
//! - **Seek, don't scan.** The file opens by reading a 64-byte header and a
//!   fixed-stride chunk table. Everything else — a section, a page's geometry,
//!   an image, an embedding matrix — is found by offset. Opening a 500 MB
//!   document to answer a question about page 400 touches three chunks, so the
//!   cost of a question is the size of its answer rather than the size of the
//!   document.
//! - **The index travels with the document.** Retrieval chunks, their
//!   embeddings and a term index live *in* the file. An agent can search a
//!   document it has never seen without an embedding pass or a side database,
//!   and the index cannot drift from the content it describes because saving
//!   the content rewrites it.
//! - **Every span can be traced.** Each node carries a content hash and,
//!   for imported documents, the source file, page and bounding box it came
//!   from. A citation is checkable rather than plausible — which is the whole
//!   difference between an agent that quotes and an agent that confabulates.
//! - **Edits are an append-only log.** Agents and humans edit the same document
//!   concurrently, so the file stores operations rather than only their result.
//!   Saving appends; history and attribution — including *which model* made a
//!   change — are inherent rather than bolted on.
//!
//! # Layout
//!
//! ```text
//! ┌──────────────────────────────────────────────┐
//! │ Header — 64 bytes, fixed                     │
//! ├──────────────────────────────────────────────┤
//! │ Chunk payloads, each 64-byte aligned         │
//! │   strings · sections · assets · geometry     │
//! │   embeddings · term index · provenance       │
//! ├──────────────────────────────────────────────┤
//! │ Chunk table — `chunk_count` × 32 bytes       │
//! ├──────────────────────────────────────────────┤
//! │ Op log — append-only segments                │
//! ├──────────────────────────────────────────────┤
//! │ Footer — 8-byte checksum of table and log    │
//! └──────────────────────────────────────────────┘
//! ```
//!
//! The chunk table sits after the payloads so that writing is a single forward
//! pass: payload offsets are only known once the payloads are written. The op
//! log sits last, before the footer, so an edit can be appended by rewriting
//! only the tail.
//!
//! # Integrity
//!
//! Opening a file checks the header checksum, that the chunk table and op log
//! lie inside the file, the content hash of every chunk, and the footer over the
//! table and log. A damaged or truncated file is refused with the failing part
//! named. Decoding stays lazy: opening does not parse sections or the op log.
//! Files written before the footer existed open with the table and log
//! unchecked; [`AdfDoc::is_checksummed`] reports which. [`recover::recover`] salvages a
//! file that was cut short. Padding between payloads is not covered, and neither
//! is the header's profile word, which sits after the header checksum.
//!
//! # What "zero-copy" does and does not mean here
//!
//! Chunk lookup, string access, assets, provenance rows and embeddings are
//! genuinely copy-free: they are slices into the mapped file. Block content is
//! *decoded* on access, because the semantic model is a recursive Rust enum
//! rather than a flat record, and pretending otherwise would mean either
//! `unsafe` transmutes or a model shaped for the disk instead of for the
//! program. Decoding is per-section and on demand, so the property that
//! matters — never paying for what you did not ask for — holds.

pub mod codec;
pub mod index;
pub mod oplog;
pub mod provenance;
pub mod read;
pub mod recover;
pub mod sha256;
pub mod styles;
pub mod wire;
pub mod write;

#[cfg(test)]
mod tests;

pub use read::AdfDoc;
pub use write::AdfWriter;

/// Check that `bytes` is a complete, verifiable ADF document: every check
/// [`AdfDoc::open`] makes, plus a decode of the op log. This is what a native
/// save runs on the bytes it read back from disk before replacing the target.
pub fn verify(bytes: &[u8]) -> Result<(), AdfError> {
    let doc = AdfDoc::open(bytes)?;
    doc.oplog()?;
    styles::check(&doc)
}

use crate::PdfError;

/// Magic bytes. `\x89` first, matching PNG's trick: a file transferred as text
/// loses the high bit and stops matching, so corruption is caught at open.
pub const MAGIC: [u8; 4] = [0x89, b'A', b'D', b'F'];

/// Format version written by this build.
pub const VERSION_MAJOR: u16 = 1;
/// Minor 2 added the profile word and the workbook chunks. A v1.1 reader
/// opens a v1.2 file unharmed: it ignores the reserved word the profile lives
/// in and skips the chunk kinds it does not know, which is what the forward
/// compatibility rules already promised.
// Minor 3 adds typed cell operations; older decoders cannot replay those tags.
// Minor 4 adds restoration, cell clearing and durable transaction groups.
// Minor 5 adds structural sheet edits (insert/delete rows and columns); older
// decoders reject the tag rather than replay a workbook with moved cells.
// Minor 6 adds the layout an undo of a delete restores (row heights, column
// widths, hidden flags) as its own structural tag; 1.5 operations are unchanged.
// Older decoders reject that tag rather than undo a delete without its layout.
// Minor 7 adds the frozen count an undo of a delete restores, as tag 10; layouts
// without a frozen pane keep tag 9. Minor 6 decoders reject tag 10.
// Minor 8 adds merges: a merge or unmerge of a range as tag 12, and the merged
// ranges an undo of a delete restores, as tag 11. Minor 7 decoders reject both
// tags, so they refuse the file rather than replay a sheet with wrong merges.
// Minor 9 lets the log hold blocks under a section parent (`oplog::section_parent`),
// so prose sections after the first are edited through the log. A minor 8 reader
// replays only the root sequence and would show later sections as imported.
// Only a file whose log holds such blocks is stamped 9; every other file keeps
// minor 8 (`MINOR_WITHOUT_SECTIONS`), so single-section files do not change.
// Minor 10 records a keyed transaction's request fingerprint under revision
// schema 3 (`history::Retry::base_schema`). A minor 9 reader does not know that
// field, so it would compare the fingerprint under schema 2 and refuse the
// retry as a different request. Only a file holding such a record is stamped
// 10; every other file keeps the minor it had.
// Minor 11 adds the staged-change review queue: a proposal as tag 13 and its
// resolution as tag 14 (`oplog::Change::Proposal`). A minor 10 reader refuses
// both tags, so it refuses the file rather than replay a queue it cannot see.
// Only a file holding queue operations is stamped 11.
// Minor 12 adds undo units: a transaction history entry that belongs to a typing
// unit is stored under tag 15 (`oplog::TAG_GROUPED_TRANSACTION`). A minor 11
// reader refuses that tag, so it refuses the file rather than undo one member of
// a unit. Only a file holding such an entry is stamped 12.
// Minor 13 adds the compaction record (`oplog::Change::Compaction`, tag 16),
// which a compacted file holds so that the revision a client held before the
// compaction is refused by name. A minor 12 reader refuses tag 16. Only a file
// holding a compaction record is stamped 13; every other file keeps its minor.
// Minor 14 adds worksheet add, remove and rename as one operation under tag 17
// (`oplog::Change::SheetStructure`, JSON). A minor 13 reader refuses tag 17, so it
// refuses the file rather than replay a sheet list it cannot see. Only a file
// holding such an operation is stamped 14; every other file keeps its minor.
// Minor 15 adds cell styles: the `Styles` chunks (kind 14) and the style base
// marker, a digest of those chunks, as tag 18 (`oplog::Change::StyleBase`). A
// minor 14 reader refuses tag 18, so it refuses a styled file rather than open it
// unformatted. Only a file holding the marker is stamped 15; every other file
// keeps its minor, and an unstyled workbook's bytes are unchanged.
// Minor 16 adds slide add, remove, move, title and notes as one operation under
// tag 21 (`oplog::Change::SlideStructure`, JSON). A minor 15 reader refuses tag
// 21, so it refuses the file rather than show a slide order it cannot see. Only a
// file holding such an operation is stamped 16; every other file keeps its minor.
// Minor 17 adds sheet move, hide and show, and row height and column width, as
// further kinds of the tag 17 operation. A minor 16 reader cannot decode those
// kinds, so it refuses the file. Only a file holding one is stamped 17; every
// other file keeps its minor.
// Minor 18 adds the slide frame block, tag 10, and the command that places one.
// A minor 17 reader meets an unknown block tag and refuses the file. Only a file
// holding a frame, in its content or its log, is stamped 18.
// Minor 19 adds notebook sections, note pages and their structural edits.
// Minor 20 adds an embedded PDF source chunk and PDF annotation operations.
// Minor 21 adds anchored agentic comment threads (`oplog::Change::Comment`, tag 24).
// Minor 22 adds list item nodes (`oplog::Change::InsertItem`, tag 25): a list
// whose items have been edited carries them as child nodes, so edits to two
// different items merge. A minor 21 reader meets an unknown operation tag and
// refuses the file rather than show the list's stale items.
// Minor 23 adds table row and cell nodes (`Change::InsertRow` and
// `Change::InsertCell`, tags 26 and 27), so edits to two different cells of one
// table merge. A file whose only promoted blocks are lists stays at 22.
pub const VERSION_MINOR: u16 = 23;

/// The minor that first supports list item nodes.
pub const MINOR_WITH_LIST_ITEMS: u16 = 22;

/// The minor that first supports table row and cell nodes.
pub const MINOR_WITH_TABLE_CELLS: u16 = 23;

/// The minor that first supports anchored comment threads.
pub const MINOR_WITH_COMMENTS: u16 = 21;

/// The minor that first supports PDF annotation overlays.
pub const MINOR_WITH_PDF_OVERLAY: u16 = 20;

/// The minor that first supports notebooks and their history.
pub const MINOR_WITH_NOTEBOOKS: u16 = 19;

/// The minor a file holding a slide frame is written under.
pub const MINOR_WITH_FRAMES: u16 = 18;

/// The minor a log moving, hiding or resizing a worksheet is written under.
pub const MINOR_WITH_SHEET_LAYOUT: u16 = 17;

/// The minor a log holding a slide edit is written under.
pub const MINOR_WITH_SLIDE_STRUCTURE: u16 = 16;

/// The minor a log holding the style base marker is written under.
pub const MINOR_WITH_STYLES: u16 = 15;

/// The minor a log adding, removing or renaming a worksheet is written under.
pub const MINOR_WITH_SHEET_STRUCTURE: u16 = 14;

/// The minor a log holding a compaction record is written under.
pub const MINOR_WITH_COMPACTION: u16 = 13;

/// The minor a log holding an undo unit is written under.
pub const MINOR_WITH_COALESCING: u16 = 12;

/// The minor a log with blocks under a later section is written under.
pub const MINOR_WITH_SECTIONS: u16 = 9;

/// The minor a log holding a schema-3 retry record is written under.
pub const MINOR_WITH_SCHEMA3_RETRY: u16 = 10;

/// The minor a log holding review-queue operations is written under.
pub const MINOR_WITH_PROPOSALS: u16 = 11;

/// The minor a log without section-parented blocks is written under. It is the
/// minor those logs had before section parents existed.
pub const MINOR_WITHOUT_SECTIONS: u16 = 8;

/// Size of the fixed header, in bytes.
pub const HEADER_LEN: usize = 64;

/// Size of one chunk-table entry, in bytes.
pub const ENTRY_LEN: usize = 32;

/// Header flag bit 0: the file ends with an [`FOOTER_LEN`]-byte checksum of
/// everything from the chunk table to the footer: the table, the padding, and
/// the op log. Every file this build writes carries it.
///
/// Chunk hashes cover payloads only. The table's own fields (kind, id, flags,
/// raw length) are covered by nothing else, so the footer is what makes a
/// flipped table entry visible.
///
/// This is a flag rather than a minor bump because a reader that predates it
/// locates every region through the header and never reads past the op log, and
/// it ignores flag bits it does not know. The byte layout of everything else is
/// unchanged.
pub const FLAG_FOOTER: u32 = 1 << 0;

/// Length of the footer when [`FLAG_FOOTER`] is set.
pub const FOOTER_LEN: usize = 8;

/// The footer over `covered`: SHA-256 truncated to 64 bits, little endian. Chunk
/// hashes use the same function, so one checksum scheme covers the file.
pub fn file_footer(covered: &[u8]) -> [u8; FOOTER_LEN] {
    sha256::sha256_u64(covered).to_le_bytes()
}

/// Where the footer sits: straight after the op log when there is one, otherwise
/// straight after the chunk table. `None` when the header's offsets overflow.
pub fn footer_offset(header: &Header) -> Option<usize> {
    if header.oplog_len == 0 {
        let table = (header.chunk_count as usize).checked_mul(ENTRY_LEN)?;
        (header.chunk_table_offset as usize).checked_add(table)
    } else {
        (header.oplog_offset as usize).checked_add(header.oplog_len as usize)
    }
}

/// Lay out the tail of a file: `out` must end where its chunk table ends, and
/// `header.chunk_table_offset` must be set. Appends the op log (empty writes
/// none) at the next aligned offset, then the footer, then writes the header.
/// Writing and appending both end here, so they cannot disagree on the layout.
pub(crate) fn seal(out: &mut Vec<u8>, header: &mut Header, log: &[u8]) {
    if log.is_empty() {
        header.oplog_offset = 0;
        header.oplog_len = 0;
    } else {
        let offset = wire::align_up(out.len());
        out.resize(offset, 0);
        out.extend_from_slice(log);
        header.oplog_offset = offset as u64;
        header.oplog_len = log.len() as u64;
    }
    header.flags |= FLAG_FOOTER;
    let footer = file_footer(&out[header.chunk_table_offset as usize..]);
    out.extend_from_slice(&footer);
    let mut head = wire::Writer::new();
    header.write(&mut head);
    out[..HEADER_LEN].copy_from_slice(&head.bytes);
}

/// What a chunk holds.
///
/// Stored as a `u16`, so a reader that meets a kind from a newer writer can
/// skip it by length rather than failing — which is what makes the format
/// forward-compatible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u16)]
pub enum ChunkKind {
    /// Document metadata: title, author, dates, source format.
    Meta = 1,
    /// The string heap every other chunk indexes into.
    Strings = 2,
    /// One section's block stream. `id` is the section index.
    Section = 3,
    /// Footnotes and endnotes.
    Footnotes = 4,
    /// One embedded asset's bytes. `id` is the asset index.
    Asset = 5,
    /// Asset directory: id, media type and dimensions for each asset.
    AssetTable = 6,
    /// Provenance rows, fixed stride.
    Provenance = 7,
    /// Retrieval chunk table: text spans an agent can cite.
    Retrieval = 8,
    /// Embedding matrix, one row per retrieval chunk.
    Embeddings = 9,
    /// Inverted term index over the retrieval chunks.
    TermIndex = 10,
    /// One typeset page's display list. `id` is the page index.
    Geometry = 11,
    /// A spreadsheet workbook directory: sheet names and defined names.
    Workbook = 12,
    /// One worksheet's cells. `id` is the sheet index.
    Sheet = 13,
    /// Cell styles. Workbook chunk `id` 0 is the interned table; sheet `n` is
    /// `id` n + 1: its row and column runs and its cell style runs. Written only
    /// with the style base marker (ADF minor 15). See `adf::styles`.
    Styles = 14,
    /// Unrecognised — carried through untouched so that round-tripping a file
    /// written by a newer version does not silently discard its data.
    PdfSource = 15,
    Unknown(u16),
}

impl ChunkKind {
    pub fn to_u16(self) -> u16 {
        match self {
            ChunkKind::Meta => 1,
            ChunkKind::Strings => 2,
            ChunkKind::Section => 3,
            ChunkKind::Footnotes => 4,
            ChunkKind::Asset => 5,
            ChunkKind::AssetTable => 6,
            ChunkKind::Provenance => 7,
            ChunkKind::Retrieval => 8,
            ChunkKind::Embeddings => 9,
            ChunkKind::TermIndex => 10,
            ChunkKind::Geometry => 11,
            ChunkKind::Workbook => 12,
            ChunkKind::Sheet => 13,
            ChunkKind::Styles => 14,
            ChunkKind::PdfSource => 15,
            ChunkKind::Unknown(value) => value,
        }
    }

    pub fn from_u16(value: u16) -> ChunkKind {
        match value {
            1 => ChunkKind::Meta,
            2 => ChunkKind::Strings,
            3 => ChunkKind::Section,
            4 => ChunkKind::Footnotes,
            5 => ChunkKind::Asset,
            6 => ChunkKind::AssetTable,
            7 => ChunkKind::Provenance,
            8 => ChunkKind::Retrieval,
            9 => ChunkKind::Embeddings,
            10 => ChunkKind::TermIndex,
            11 => ChunkKind::Geometry,
            12 => ChunkKind::Workbook,
            13 => ChunkKind::Sheet,
            14 => ChunkKind::Styles,
            15 => ChunkKind::PdfSource,
            other => ChunkKind::Unknown(other),
        }
    }
}

/// Chunk flags.
pub mod chunk_flags {
    /// Payload is deflate-compressed; `raw_len` gives its inflated size.
    pub const COMPRESSED: u16 = 1 << 0;
}

/// One chunk-table entry: 32 bytes, fixed stride so the table is an array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkEntry {
    pub kind: ChunkKind,
    pub flags: u16,
    /// Ordinal within the kind — the section number, the page number, the
    /// asset index. Zero for kinds that occur once.
    pub id: u32,
    pub offset: u64,
    /// Bytes stored on disk.
    pub len: u32,
    /// Bytes after decompression; equal to `len` when not compressed.
    pub raw_len: u32,
    /// Content hash of the uncompressed payload.
    pub hash: u64,
}

impl ChunkEntry {
    pub fn is_compressed(&self) -> bool {
        self.flags & chunk_flags::COMPRESSED != 0
    }

    pub fn write(&self, out: &mut wire::Writer) {
        out.u16(self.kind.to_u16());
        out.u16(self.flags);
        out.u32(self.id);
        out.u64(self.offset);
        out.u32(self.len);
        out.u32(self.raw_len);
        out.u64(self.hash);
    }

    pub fn read(reader: &mut wire::Reader<'_>) -> Result<ChunkEntry, AdfError> {
        Ok(ChunkEntry {
            kind: ChunkKind::from_u16(reader.u16()?),
            flags: reader.u16()?,
            id: reader.u32()?,
            offset: reader.u64()?,
            len: reader.u32()?,
            raw_len: reader.u32()?,
            hash: reader.u64()?,
        })
    }
}

/// What kind of document an ADF file holds.
///
/// One container, several document types. The chunk kinds a file uses follow
/// from its profile, so a reader can tell a workbook from a report by looking
/// at the header rather than by opening chunks and guessing from what it
/// finds.
///
/// The value lives in the word the v1.1 header reserved, which has two
/// consequences worth stating plainly. A file written before profiles existed
/// reads back as `Document` — which is what it was. And the word sits outside
/// the header checksum, so a profile corrupted in transit is not detected;
/// that is the price of not invalidating every file already written, and it
/// costs a mis-chosen decoder rather than a bad offset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Profile {
    /// Prose: sections of blocks. The original ADF, and still the default.
    #[default]
    Document,
    /// A workbook: sheets of typed cells, formulas kept alongside their
    /// cached results.
    Spreadsheet,
    /// Written by a build that knows a profile this one does not. The chunks
    /// this reader does recognise still read, so meeting a future profile
    /// degrades to "what I understand of it" rather than to an error.
    Other(u32),
}

impl Profile {
    pub fn to_u32(self) -> u32 {
        match self {
            Profile::Document => 0,
            Profile::Spreadsheet => 1,
            Profile::Other(value) => value,
        }
    }

    pub fn from_u32(value: u32) -> Profile {
        match value {
            0 => Profile::Document,
            1 => Profile::Spreadsheet,
            other => Profile::Other(other),
        }
    }

    /// The name used on the command line and in JSON output.
    pub fn name(self) -> &'static str {
        match self {
            Profile::Document => "document",
            Profile::Spreadsheet => "spreadsheet",
            Profile::Other(_) => "unknown",
        }
    }
}

/// The fixed 64-byte header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version_major: u16,
    pub version_minor: u16,
    pub flags: u32,
    pub chunk_count: u32,
    pub chunk_table_offset: u64,
    pub oplog_offset: u64,
    pub oplog_len: u64,
    /// Stable identity for this document, preserved across saves. Actors in the
    /// op log are scoped to it.
    pub doc_id: [u8; 16],
    /// Which kind of document this file holds. See [`Profile`].
    pub profile: Profile,
}

impl Header {
    pub fn write(&self, out: &mut wire::Writer) {
        let start = out.len();
        out.raw(&MAGIC);
        out.u16(self.version_major);
        out.u16(self.version_minor);
        out.u32(self.flags);
        out.u32(self.chunk_count);
        out.u64(self.chunk_table_offset);
        out.u64(self.oplog_offset);
        out.u64(self.oplog_len);
        out.raw(&self.doc_id);
        // Checksum of everything above, so a header damaged in transit is
        // caught at open rather than misread as valid offsets.
        let checksum = sha256::sha256_u64(&out.bytes[start..]) as u32;
        out.u32(checksum);
        // The word v1.1 reserved. It follows the checksum rather than
        // preceding it so that the bytes a v1.1 reader checksums are
        // unchanged, which is what lets it open a v1.2 file at all.
        out.u32(self.profile.to_u32());
        debug_assert_eq!(out.len() - start, HEADER_LEN);
    }

    pub fn read(bytes: &[u8]) -> Result<Header, AdfError> {
        // Magic before length. A short file that is not ADF at all should say
        // so; reporting it as truncated would send a caller looking for a
        // damaged ADF document instead of a `.pdf` handed to the wrong reader.
        if !bytes.starts_with(&MAGIC) {
            return Err(AdfError::NotAdf);
        }
        let head = bytes.get(..HEADER_LEN).ok_or(AdfError::Truncated)?;
        let mut reader = wire::Reader::new(head);
        reader.take(4)?;

        let mut header = Header {
            version_major: reader.u16()?,
            version_minor: reader.u16()?,
            flags: reader.u32()?,
            chunk_count: reader.u32()?,
            chunk_table_offset: reader.u64()?,
            oplog_offset: reader.u64()?,
            oplog_len: reader.u64()?,
            doc_id: {
                let mut id = [0u8; 16];
                id.copy_from_slice(reader.take(16)?);
                id
            },
            // Filled in below; it is stored after the checksum.
            profile: Profile::Document,
        };

        let expected = sha256::sha256_u64(&head[..HEADER_LEN - 8]) as u32;
        if reader.u32()? != expected {
            return Err(AdfError::Malformed("header checksum mismatch"));
        }
        header.profile = Profile::from_u32(reader.u32()?);

        // Major version is a compatibility barrier; minor is not. A v1.7 file
        // opens in a v1.0 reader with its unknown chunks skipped.
        if header.version_major != VERSION_MAJOR {
            return Err(AdfError::UnsupportedVersion(header.version_major));
        }
        Ok(header)
    }
}

/// What can go wrong reading an ADF file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdfError {
    /// The magic bytes do not match.
    NotAdf,
    /// The file ends inside a structure that should have continued.
    Truncated,
    /// Structurally invalid: a bad tag, an impossible count, a failed checksum.
    Malformed(&'static str),
    /// Written by a major version this build does not implement.
    UnsupportedVersion(u16),
    /// A chunk referenced by the table is not present.
    MissingChunk(ChunkKind),
    /// A chunk's bytes do not match the content hash its table entry records:
    /// the file was altered or damaged after it was written.
    ChunkChecksum { kind: ChunkKind, id: u32 },
    /// The footer does not match the chunk table or op log: they were altered in
    /// place. A file cut short is reported as [`AdfError::Truncated`] instead.
    FooterChecksum,
}

impl std::fmt::Display for AdfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdfError::NotAdf => write!(f, "not an ADF document"),
            AdfError::Truncated => write!(f, "ADF document is truncated"),
            AdfError::Malformed(why) => write!(f, "malformed ADF document: {why}"),
            AdfError::UnsupportedVersion(major) => {
                write!(
                    f,
                    "ADF major version {major} is not supported by this build"
                )
            }
            AdfError::MissingChunk(kind) => write!(f, "ADF document has no {kind:?} chunk"),
            AdfError::ChunkChecksum { kind, id } => write!(
                f,
                "ADF {kind:?} chunk {id} fails its checksum; the file was altered or damaged"
            ),
            AdfError::FooterChecksum => write!(
                f,
                "ADF footer does not match the chunk table or operation log; the file was altered or damaged"
            ),
        }
    }
}

impl std::error::Error for AdfError {}

impl From<AdfError> for PdfError {
    fn from(error: AdfError) -> PdfError {
        match error {
            AdfError::UnsupportedVersion(major) => {
                PdfError::Unsupported(format!("ADF major version {major}"))
            }
            AdfError::MissingChunk(kind) => PdfError::MissingPart(format!("{kind:?}")),
            other => PdfError::Malformed(other.to_string()),
        }
    }
}
