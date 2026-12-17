// SPDX-License-Identifier: AGPL-3.0-or-later
//! Per-operation configurable resource budgets for malformed-input,
//! decompression-bomb, and runaway-automation defense.
//!
//! Every limit defaults to the engine's established safe ceiling and can be
//! tightened per call (for example when ingesting untrusted user uploads or
//! executing sandboxed plugin requests). Exceeding any budget returns a
//! structured [`PdfError::ResourceLimit`] rather than panicking or allocating
//! without bound.

use serde::{Deserialize, Serialize};

use crate::PdfError;

/// Default maximum input document size (128 MiB).
pub const DEFAULT_MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;
/// Default maximum ZIP member count.
pub const DEFAULT_MAX_ZIP_ENTRIES: usize = 65_536;
/// Default maximum uncompressed size of a single ZIP member (128 MiB).
pub const DEFAULT_MAX_ZIP_ENTRY_BYTES: usize = 128 * 1024 * 1024;
/// Default maximum total uncompressed size across all ZIP members (512 MiB).
pub const DEFAULT_MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
/// Default maximum OLE2 stream size (128 MiB).
pub const DEFAULT_MAX_OLE_STREAM_BYTES: u64 = 128 * 1024 * 1024;
/// Default maximum pages/sections/slides checked on open.
pub const DEFAULT_MAX_PAGES: usize = 10_000;
/// Default maximum commands per transaction batch.
pub const DEFAULT_MAX_COMMANDS_PER_TX: usize = 1_000;
/// Default maximum items per paginated query response.
pub const DEFAULT_MAX_QUERY_RESULTS: usize = crate::agent_ops::MAX_QUERY_LIMIT;
/// Default maximum exchange export payload size (256 MiB).
pub const DEFAULT_MAX_EXPORT_BYTES: usize = 256 * 1024 * 1024;
/// Default maximum retained audit entries per automation host.
pub const DEFAULT_MAX_AUDIT_ENTRIES: usize = 1_000;

/// Per-operation resource limits enforced across parsing, container reading,
/// transaction execution, queries, exchange export, and plugin automation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLimits {
    /// Maximum raw input byte length accepted on open.
    #[serde(default = "default_max_input_bytes")]
    pub max_input_bytes: usize,
    /// Maximum member count inside a ZIP container (OOXML / ODF / EPUB).
    #[serde(default = "default_max_zip_entries")]
    pub max_zip_entries: usize,
    /// Maximum uncompressed bytes for one ZIP member.
    #[serde(default = "default_max_zip_entry_bytes")]
    pub max_zip_entry_bytes: usize,
    /// Maximum total uncompressed bytes across a ZIP container.
    #[serde(default = "default_max_zip_uncompressed_bytes")]
    pub max_zip_uncompressed_bytes: u64,
    /// Maximum byte length read from one OLE2 stream.
    #[serde(default = "default_max_ole_stream_bytes")]
    pub max_ole_stream_bytes: u64,
    /// Maximum page/section count permitted by an operation.
    #[serde(default = "default_max_pages")]
    pub max_pages: usize,
    /// Maximum commands permitted in a single transaction or proposal batch.
    #[serde(default = "default_max_commands_per_tx")]
    pub max_commands_per_tx: usize,
    /// Maximum results returned in a single bounded query page.
    #[serde(default = "default_max_query_results")]
    pub max_query_results: usize,
    /// Maximum bytes emitted by an exchange export operation.
    #[serde(default = "default_max_export_bytes")]
    pub max_export_bytes: usize,
    /// Maximum retained entries in a bounded automation audit ring buffer.
    #[serde(default = "default_max_audit_entries")]
    pub max_audit_entries: usize,
}

fn default_max_input_bytes() -> usize {
    DEFAULT_MAX_INPUT_BYTES
}
fn default_max_zip_entries() -> usize {
    DEFAULT_MAX_ZIP_ENTRIES
}
fn default_max_zip_entry_bytes() -> usize {
    DEFAULT_MAX_ZIP_ENTRY_BYTES
}
fn default_max_zip_uncompressed_bytes() -> u64 {
    DEFAULT_MAX_ZIP_UNCOMPRESSED_BYTES
}
fn default_max_ole_stream_bytes() -> u64 {
    DEFAULT_MAX_OLE_STREAM_BYTES
}
fn default_max_pages() -> usize {
    DEFAULT_MAX_PAGES
}
fn default_max_commands_per_tx() -> usize {
    DEFAULT_MAX_COMMANDS_PER_TX
}
fn default_max_query_results() -> usize {
    DEFAULT_MAX_QUERY_RESULTS
}
fn default_max_export_bytes() -> usize {
    DEFAULT_MAX_EXPORT_BYTES
}
fn default_max_audit_entries() -> usize {
    DEFAULT_MAX_AUDIT_ENTRIES
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: DEFAULT_MAX_INPUT_BYTES,
            max_zip_entries: DEFAULT_MAX_ZIP_ENTRIES,
            max_zip_entry_bytes: DEFAULT_MAX_ZIP_ENTRY_BYTES,
            max_zip_uncompressed_bytes: DEFAULT_MAX_ZIP_UNCOMPRESSED_BYTES,
            max_ole_stream_bytes: DEFAULT_MAX_OLE_STREAM_BYTES,
            max_pages: DEFAULT_MAX_PAGES,
            max_commands_per_tx: DEFAULT_MAX_COMMANDS_PER_TX,
            max_query_results: DEFAULT_MAX_QUERY_RESULTS,
            max_export_bytes: DEFAULT_MAX_EXPORT_BYTES,
            max_audit_entries: DEFAULT_MAX_AUDIT_ENTRIES,
        }
    }
}

impl ResourceLimits {
    /// Conservative preset suitable for untrusted uploads and sandboxed plugins.
    pub fn strict() -> Self {
        Self {
            max_input_bytes: 16 * 1024 * 1024,
            max_zip_entries: 4_096,
            max_zip_entry_bytes: 16 * 1024 * 1024,
            max_zip_uncompressed_bytes: 64 * 1024 * 1024,
            max_ole_stream_bytes: 16 * 1024 * 1024,
            max_pages: 500,
            max_commands_per_tx: 64,
            max_query_results: 100,
            max_export_bytes: 32 * 1024 * 1024,
            max_audit_entries: 256,
        }
    }

    /// Resolve a named preset (`"default"` or `"strict"`).
    pub fn from_preset(name: &str) -> Result<Self, PdfError> {
        match name.trim().to_ascii_lowercase().as_str() {
            "" | "default" | "standard" => Ok(Self::default()),
            "strict" | "untrusted" => Ok(Self::strict()),
            other => Err(PdfError::Unsupported(format!(
                "unknown resource limits preset '{other}'; expected default or strict"
            ))),
        }
    }

    /// Return the tighter of `self` and `cap` on every dimension so a plugin
    /// manifest can never widen host-enforced limits.
    pub fn clamp_to(&self, cap: &Self) -> Self {
        Self {
            max_input_bytes: self.max_input_bytes.min(cap.max_input_bytes),
            max_zip_entries: self.max_zip_entries.min(cap.max_zip_entries),
            max_zip_entry_bytes: self.max_zip_entry_bytes.min(cap.max_zip_entry_bytes),
            max_zip_uncompressed_bytes: self
                .max_zip_uncompressed_bytes
                .min(cap.max_zip_uncompressed_bytes),
            max_ole_stream_bytes: self.max_ole_stream_bytes.min(cap.max_ole_stream_bytes),
            max_pages: self.max_pages.min(cap.max_pages),
            max_commands_per_tx: self.max_commands_per_tx.min(cap.max_commands_per_tx),
            max_query_results: self.max_query_results.min(cap.max_query_results),
            max_export_bytes: self.max_export_bytes.min(cap.max_export_bytes),
            max_audit_entries: self.max_audit_entries.min(cap.max_audit_entries),
        }
    }

    /// Check raw input size against `max_input_bytes`.
    pub fn check_input_bytes(&self, len: usize) -> Result<(), PdfError> {
        if len > self.max_input_bytes {
            return Err(PdfError::ResourceLimit(format!(
                "input size {len} bytes exceeds configured limit {} bytes",
                self.max_input_bytes
            )));
        }
        Ok(())
    }

    /// Check page or section count against `max_pages`.
    pub fn check_pages(&self, count: usize) -> Result<(), PdfError> {
        if count > self.max_pages {
            return Err(PdfError::ResourceLimit(format!(
                "document page/section count {count} exceeds configured limit {}",
                self.max_pages
            )));
        }
        Ok(())
    }

    /// Check command count in a transaction batch against `max_commands_per_tx`.
    pub fn check_commands(&self, count: usize) -> Result<(), PdfError> {
        if count > self.max_commands_per_tx {
            return Err(PdfError::ResourceLimit(format!(
                "transaction has {count} command(s), exceeding configured limit {}",
                self.max_commands_per_tx
            )));
        }
        Ok(())
    }

    /// Check exported byte count against `max_export_bytes`.
    pub fn check_export_bytes(&self, len: usize) -> Result<(), PdfError> {
        if len > self.max_export_bytes {
            return Err(PdfError::ResourceLimit(format!(
                "export size {len} bytes exceeds configured limit {} bytes",
                self.max_export_bytes
            )));
        }
        Ok(())
    }
}
