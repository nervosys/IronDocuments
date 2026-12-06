// SPDX-License-Identifier: AGPL-3.0-or-later
//! Salvage of ADF files that a truncation has cut short.
//!
//! Truncation removes bytes from the end, so it takes the footer first, then the
//! op log, and only then the chunk table. [`recover`] keeps the snapshot and
//! every operation that decodes whole, and reports exactly what was not kept.
//! It refuses rather than guess in the cases the format cannot localize:
//!
//! - **Snapshot or table incomplete.** A chunk cannot be dropped without
//!   silently changing the document, so there is no partial snapshot. A file cut
//!   inside its chunk table has no snapshot to recover.
//! - **Damage that is not truncation.** When the file is complete and its footer
//!   disagrees with the table or log, which bytes changed cannot be located, so
//!   nothing is salvaged. Opening such a file reports the footer mismatch.
//!
//! A truncated log's surviving bytes are a prefix of what was written, so an
//! operation that decodes is one that was written. A cut that removes only the
//! footer keeps the whole region, which decodes, and regenerates the footer.
//!
//! Recovery never changes its input. Callers store the returned bytes at a new
//! path, create-only.

use super::oplog::OpLog;
use super::{AdfDoc, AdfError, ENTRY_LEN, FLAG_FOOTER, Header, footer_offset, seal};

/// What recovery found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing was lost. The file was whole, or its only damage was a cut
    /// footer, which is regenerated.
    Intact,
    /// The op log was cut short. Operations before the cut were kept.
    LogTruncated,
}

/// What a recovery kept and what it could not keep. Counts are operations.
///
/// The format stores no total operation count. A truncated log therefore cannot
/// say exactly how many operations it lost: the bytes that would have said so
/// were cut. `declared_at_least` and `lost_at_least` are the counts the surviving
/// segment headers prove, and `exact` says whether nothing was cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub outcome: Outcome,
    /// True when the counts are the whole log. False whenever bytes were cut,
    /// because the operations the cut removed are not counted anywhere.
    pub exact: bool,
    /// Operations declared by surviving segment headers. A lower bound on the
    /// log's size when `exact` is false.
    pub declared_at_least: u64,
    /// Operations present in the returned file.
    pub recovered: u64,
    /// Operations the log held that the returned file does not. A lower bound
    /// when `exact` is false.
    pub lost_at_least: u64,
    /// Log bytes that are present but do not decode.
    pub bytes_discarded: u64,
    /// Log bytes the file should contain and does not.
    pub bytes_missing: u64,
    /// Whether the returned file has a footer the input did not have.
    pub footer_restored: bool,
}

/// A recovered file and its report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovered {
    pub bytes: Vec<u8>,
    pub report: Report,
}

/// Recover what can be proven from `bytes`. See the module documentation.
///
/// Errors name the damage that prevented recovery. A returned file has been
/// opened, its footer checked and its log decoded before it is returned.
pub fn recover(bytes: &[u8]) -> Result<Recovered, AdfError> {
    let header = Header::read(bytes)?;
    let available = bytes.len();
    let table_start = header.chunk_table_offset as usize;
    let table_end = (header.chunk_count as usize)
        .checked_mul(ENTRY_LEN)
        .and_then(|len| table_start.checked_add(len))
        .ok_or(AdfError::Truncated)?;
    let footer_at = footer_offset(&header).ok_or(AdfError::Truncated)?;
    let footer_len = if header.flags & FLAG_FOOTER != 0 {
        super::FOOTER_LEN
    } else {
        0
    };

    // Whole file present: it either opens or it is refused with the reason.
    if available >= footer_at + footer_len {
        let count = verified_count(bytes)?;
        return Ok(Recovered {
            bytes: bytes.to_vec(),
            report: intact_report(count, false),
        });
    }

    // Only the footer was cut. The table and log are complete and the footer
    // covers exactly them, so it is regenerated rather than trusted.
    if footer_len > 0 && available >= footer_at {
        // With a log, the footer follows it, so the log is `oplog_offset..footer_at`.
        let log = if header.oplog_len > 0 {
            &bytes[header.oplog_offset as usize..footer_at]
        } else {
            &[][..]
        };
        let rebuilt = rebuild(&bytes[..table_end], &header, log)?;
        let count = verified_count(&rebuilt)?;
        return Ok(Recovered {
            bytes: rebuilt,
            report: intact_report(count, true),
        });
    }

    // The table itself must be whole. Without it there is no snapshot.
    if available < table_end {
        return Err(AdfError::Truncated);
    }

    // The log was cut. Keep every operation that decodes whole.
    let log_start = header.oplog_offset as usize;
    let log_end = log_start.saturating_add(header.oplog_len as usize);
    let (region, has_log) = if header.oplog_len == 0 {
        (&bytes[0..0], false)
    } else {
        (
            &bytes[log_start.min(available)..available.min(log_end)],
            true,
        )
    };
    let (log, scan) = OpLog::scan_prefix(region);
    let log_bytes = if log.is_empty() {
        Vec::new()
    } else {
        log.encode()
    };
    let rebuilt = rebuild(&bytes[..table_end], &header, &log_bytes)?;
    verified_count(&rebuilt)?;

    let recovered = scan.recovered as u64;
    let declared = scan.declared as u64;
    let missing = if has_log {
        log_end - available.max(log_start)
    } else {
        0
    };
    Ok(Recovered {
        bytes: rebuilt,
        report: Report {
            outcome: Outcome::LogTruncated,
            exact: false,
            declared_at_least: declared,
            recovered,
            lost_at_least: declared.saturating_sub(recovered),
            bytes_discarded: (region.len() - scan.valid_bytes) as u64,
            bytes_missing: missing as u64,
            // The input's footer was among the bytes cut, so the output's is new.
            footer_restored: true,
        },
    })
}

fn intact_report(count: u64, footer_restored: bool) -> Report {
    Report {
        outcome: Outcome::Intact,
        exact: true,
        declared_at_least: count,
        recovered: count,
        lost_at_least: 0,
        bytes_discarded: 0,
        bytes_missing: 0,
        footer_restored,
    }
}

/// Open `bytes` in full and return the operation count, so no output leaves
/// recovery without having passed the same checks as any other open.
fn verified_count(bytes: &[u8]) -> Result<u64, AdfError> {
    let doc = AdfDoc::open(bytes)?;
    let count = doc.oplog()?.len() as u64;
    super::styles::check(&doc)?;
    Ok(count)
}

/// Rebuild the tail of a file from its snapshot (everything through the chunk
/// table) and an op-log region. The header is rewritten with the new log
/// position, length and footer.
fn rebuild(snapshot: &[u8], header: &Header, log: &[u8]) -> Result<Vec<u8>, AdfError> {
    if snapshot.len() < super::HEADER_LEN {
        return Err(AdfError::Truncated);
    }
    let mut out = snapshot.to_vec();
    let mut header = *header;
    seal(&mut out, &mut header, log);
    Ok(out)
}
