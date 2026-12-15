// SPDX-License-Identifier: AGPL-3.0-or-later
//! Opt-out usage telemetry for the IronDocuments binaries: a thin adapter over
//! the shared [`irontelemetry`] client.
//!
//! The `irondoc`/`idoc` CLI, its MCP server and the desktop reader report what
//! ran, never what it ran on. `irontelemetry` does the work: per-install
//! registration at [`REGISTER_URL`], OTLP/JSON trace export to [`TRACES_URL`],
//! the install id, the background thread and the exit budget. This module only
//! says who is reporting (`service.name` `irondocuments` and the [`Surface`]),
//! which variables turn it off, where its state lives, and which format ids
//! may be sent.
//!
//! # What is sent
//!
//! Per batch (the OTLP resource): `service.name`, `service.version`,
//! `os.type`, `host.arch`, `telemetry.locale` and `telemetry.install_id`, a
//! random UUID made once per state folder; once per session, `irontelemetry`'s
//! Basic device and network data (OS and version, CPU type and cores, memory to
//! the nearest GiB, the connection type). Per span: `event.type`, `severity`,
//! `session.id` (random per process), `surface`, the command, MCP tool or
//! reader action name, and where known `subcommand`, the `outcome`
//! (`success`/`failure`), the input and output format id (from
//! [`otlp::format_id`]'s fixed list) and a size bucket. Never document
//! content, file names, paths, arguments, error text, or a user identifier:
//! every span string must pass [`otlp::token`], which is too narrow to carry a
//! path or a sentence.
//!
//! The client sends nothing that names you, but the server records the IP
//! address each report comes from and the country it resolves to; see
//! [`DEFAULT_DISCLOSURE`].
//!
//! # Off switches
//!
//! [`opted_out`]: `IRONDOCUMENTS_NO_TELEMETRY` = `1`/`true`,
//! `IRONDOCUMENTS_OFFLINE` = `1`/`true`, `DO_NOT_TRACK` set to anything but
//! empty or `0`, or `CI` set (to anything but empty, `0` or `false`). A
//! process with no local state folder sends nothing either.
//!
//! # The library never sends
//!
//! Nothing here runs unless a binary calls [`start`]. A crate that depends on
//! `irondocuments` as a library makes no network calls; [`record`] and
//! [`shutdown`] are no-ops until [`start`] has succeeded in this process.

use std::path::PathBuf;

pub use irontelemetry::{
    AppConfig, CLI_EXIT_BUDGET, DEFAULT_DISCLOSURE, DEFAULT_REGISTER_URL as REGISTER_URL,
    DEFAULT_TRACES_URL as TRACES_URL, EventType, Severity, Span, enabled, flush, record, shutdown,
};

/// `service.name`. Allowlisted on the server; never change it.
pub const SERVICE_NAME: &str = "irondocuments";
/// `1` or `true` turns telemetry off.
pub const NO_TELEMETRY_ENV: &str = "IRONDOCUMENTS_NO_TELEMETRY";
/// `1` or `true` turns telemetry (and anything else networked) off.
pub const OFFLINE_ENV: &str = "IRONDOCUMENTS_OFFLINE";

/// Which binary is reporting, sent as the `surface` span attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Cli,
    Mcp,
    Reader,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Surface::Cli => "cli",
            Surface::Mcp => "mcp",
            Surface::Reader => "reader",
        }
    }
}

/// Whether the environment turns telemetry off. `get` reads one variable.
pub fn opted_out(get: impl Fn(&str) -> Option<String>) -> bool {
    irontelemetry::optout::opted_out(&[NO_TELEMETRY_ENV, OFFLINE_ENV], get)
}

/// [`opted_out`] for this process's environment.
pub fn opted_out_here() -> bool {
    opted_out(|name| std::env::var(name).ok())
}

/// The folder telemetry keeps its install id and token in: `telemetry` under
/// the crate's local state folder ([`crate::replica::state_dir`]).
pub fn state_dir() -> Option<PathBuf> {
    crate::replica::state_dir().map(|dir| dir.join("telemetry"))
}

/// The `irontelemetry` configuration for `surface` at `version`: both of
/// IronDocuments' own opt-out variables, the replica's state folder, and no
/// device source or notice, so only the Basic device tier is ever sent.
pub fn config(surface: Surface, version: &str) -> AppConfig {
    AppConfig::new(SERVICE_NAME, version, state_dir())
        .with_opt_out_env(NO_TELEMETRY_ENV)
        .with_opt_out_env(OFFLINE_ENV)
        .with_surface(surface.as_str())
}

/// Start this process's telemetry session, unless the environment opts out
/// or there is no local state folder. Records `session.start`. Only the
/// binaries call this. Returns whether telemetry is on.
pub fn start(surface: Surface, version: &str) -> bool {
    // `irontelemetry` checks the same variables; asking first keeps the
    // promise local and resolves no state folder when opted out.
    if opted_out_here() {
        return false;
    }
    irontelemetry::start(config(surface, version))
}

/// Span values IronDocuments adds to `irontelemetry`'s: format ids from a
/// fixed list, plus the shared size buckets and token check.
pub mod otlp {
    pub use irontelemetry::otlp::{AttrValue, size_bucket, token};

    /// The format id for a document path, from its extension, if the extension
    /// is one this engine reads or writes. Only the id from this fixed list is
    /// ever sent; the path and the name never are.
    pub fn format_of_path(path: &str) -> Option<&'static str> {
        let ext = std::path::Path::new(path).extension()?.to_str()?;
        format_id(ext)
    }

    /// `name` as one of the fixed format ids, if it is one (case-insensitive;
    /// common aliases fold to their id). Anything else is `None`.
    pub fn format_id(name: &str) -> Option<&'static str> {
        const IDS: &[(&str, &str)] = &[
            ("pdf", "pdf"),
            ("docx", "docx"),
            ("docm", "docx"),
            ("pptx", "pptx"),
            ("pptm", "pptx"),
            ("ppsx", "pptx"),
            ("xlsx", "xlsx"),
            ("xlsm", "xlsx"),
            ("odt", "odt"),
            ("ods", "ods"),
            ("odp", "odp"),
            ("doc", "doc"),
            ("xls", "xls"),
            ("ppt", "ppt"),
            ("epub", "epub"),
            ("rtf", "rtf"),
            ("html", "html"),
            ("htm", "html"),
            ("xhtml", "html"),
            ("md", "markdown"),
            ("markdown", "markdown"),
            ("csv", "csv"),
            ("tsv", "csv"),
            ("txt", "text"),
            ("text", "text"),
            ("typ", "typst"),
            ("typst", "typst"),
            ("tex", "latex"),
            ("latex", "latex"),
            ("adf", "adf"),
            ("apdf", "adf"),
            ("json", "json"),
            ("ipynb", "ipynb"),
        ];
        let lower = name.trim().to_ascii_lowercase();
        IDS.iter().find(|(k, _)| *k == lower).map(|(_, id)| *id)
    }
}

#[cfg(test)]
mod tests {
    use super::otlp::{format_id, format_of_path, size_bucket, token};
    use super::*;
    use irontelemetry::{Client, Endpoints, Request, Response, Transport, TransportError};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[test]
    fn the_endpoints_are_the_full_signal_paths() {
        assert_eq!(TRACES_URL, "https://telemetry.nervosys.ai/v1/traces");
        assert_eq!(REGISTER_URL, "https://telemetry.nervosys.ai/v1/register");
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| map.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }

    #[test]
    fn opt_out_switches_parse_as_documented() {
        assert!(!opted_out(env(&[])));
        for (k, v) in [
            (NO_TELEMETRY_ENV, "1"),
            (NO_TELEMETRY_ENV, "true"),
            (NO_TELEMETRY_ENV, "TRUE"),
            (OFFLINE_ENV, "1"),
            (OFFLINE_ENV, "true"),
            ("DO_NOT_TRACK", "1"),
            ("DO_NOT_TRACK", "yes"),
            ("DO_NOT_TRACK", "true"),
            ("CI", "true"),
            ("CI", "1"),
            ("CI", "github"),
        ] {
            assert!(opted_out(env(&[(k, v)])), "{k}={v}");
        }
        for (k, v) in [
            (NO_TELEMETRY_ENV, "0"),
            (NO_TELEMETRY_ENV, "false"),
            (NO_TELEMETRY_ENV, ""),
            (OFFLINE_ENV, "0"),
            ("DO_NOT_TRACK", ""),
            ("DO_NOT_TRACK", "0"),
            ("CI", ""),
            ("CI", "0"),
            ("CI", "false"),
        ] {
            assert!(!opted_out(env(&[(k, v)])), "{k}={v}");
        }
    }

    #[test]
    fn the_config_carries_both_off_switches_and_validates() {
        for surface in [Surface::Cli, Surface::Mcp, Surface::Reader] {
            let c = config(surface, "1.0.0");
            assert_eq!(c.validate(), Ok(()));
            assert_eq!(c.service_name, "irondocuments");
            assert_eq!(c.surface.as_deref(), Some(surface.as_str()));
            assert!(token(surface.as_str()).is_some());
            // The shared client itself refuses to start under either of our
            // variables, not only this adapter.
            assert!(c.opted_out_in(env(&[(OFFLINE_ENV, "1")])));
            assert!(c.opted_out_in(env(&[(NO_TELEMETRY_ENV, "1")])));
            assert!(!c.opted_out_in(env(&[])));
            // Basic tier only: no notice, no device source.
            assert!(c.notice.is_none() && c.device_source.is_none());
        }
    }

    #[test]
    fn this_test_process_is_opted_out() {
        // .cargo/config.toml sets IRONDOCUMENTS_NO_TELEMETRY for every test.
        assert!(opted_out_here());
        assert!(!start(Surface::Cli, "0.0.0-test"));
        assert!(!enabled());
    }

    #[test]
    fn formats_come_from_a_fixed_list_and_sizes_from_buckets() {
        assert_eq!(format_of_path("C:\\docs\\Budget 2027.XLSX"), Some("xlsx"));
        assert_eq!(format_of_path("/tmp/notes.md"), Some("markdown"));
        assert_eq!(format_of_path("/tmp/archive.tar.gz"), None);
        assert_eq!(format_of_path("no-extension"), None);
        assert_eq!(format_id("PDF"), Some("pdf"));
        assert_eq!(format_id("secret-plan"), None);
        assert_eq!(size_bucket(0), "under-100kb");
        assert_eq!(size_bucket(500 * 1024), "100kb-1mb");
        assert_eq!(size_bucket(u64::MAX), "over-100mb");
        // Every id we can send survives the shared token check.
        for ext in ["pdf", "docm", "md", "txt", "apdf", "ipynb", "tex"] {
            let id = format_id(ext).unwrap();
            assert!(token(id).is_some(), "{id}");
        }
    }

    const BASE: &str = "https://telemetry.example.test";

    /// An in-memory server: grants a token, accepts traces, records each
    /// (path, body). Nothing leaves the process.
    struct Fake(Arc<Mutex<Vec<(String, String)>>>);

    impl Transport for Fake {
        fn send(&self, req: Request<'_>) -> Result<Response, TransportError> {
            let path = req.url.trim_start_matches(BASE).to_string();
            let body = String::from_utf8(req.body.to_vec()).unwrap();
            self.0.lock().unwrap().push((path.clone(), body));
            let (status, body) = match path.as_str() {
                "/v1/register" => (
                    201,
                    format!(r#"{{"token":"tok-1","signals":"traces","endpoint":"{BASE}/v1"}}"#),
                ),
                _ => (200, "{}".to_string()),
            };
            Ok(Response {
                status,
                body: body.into_bytes(),
            })
        }
    }

    #[test]
    fn our_spans_reach_the_wire_without_paths_or_names() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("irondoc-telemetry-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut c = config(Surface::Mcp, "1.0.0").with_endpoints(Endpoints::under(BASE));
        c.state_dir = Some(dir.clone());
        let seen = Arc::new(Mutex::new(Vec::new()));
        // This test process is opted out; the session reads an empty environment.
        let client = Client::start(c, |_| None, Box::new(Fake(seen.clone()))).unwrap();
        let path = "C:\\Users\\someone\\Secret Plan.docx";
        client.record(
            Span::new(EventType::Command, "convert")
                .str("outcome", "success")
                .str("format.input", format_of_path(path).unwrap())
                .str("size.bucket", size_bucket(5 * 1024 * 1024))
                .str("leak", path),
        );
        client.shutdown(Duration::from_secs(60));

        let seen = seen.lock().unwrap().clone();
        let traces: Vec<&String> = seen
            .iter()
            .filter(|(p, _)| p == "/v1/traces")
            .map(|(_, b)| b)
            .collect();
        assert_eq!(traces.len(), 1, "{seen:?}");
        let body = traces[0];
        for needle in [
            "\"irondocuments\"",
            "\"session.start\"",
            "\"convert\"",
            "\"mcp\"",
            "\"docx\"",
            "\"1mb-10mb\"",
            "\"success\"",
        ] {
            assert!(body.contains(needle), "{needle} missing from {body}");
        }
        for needle in ["Secret", "someone", "Users", "leak"] {
            assert!(!body.contains(needle), "{needle} leaked into {body}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
