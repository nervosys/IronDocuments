// SPDX-License-Identifier: AGPL-3.0-or-later
//! OTLP/JSON trace payloads, built by hand.
//!
//! The shape is `resourceSpans` → `scopeSpans` → `spans`, as the OTLP/HTTP JSON
//! encoding has it: trace and span ids in lowercase hex, times as decimal
//! strings of Unix nanoseconds, integers as `intValue` strings. The ingest
//! bridge reads only the resource attributes and span attributes named in the
//! company's semantic conventions, and persists every span attribute verbatim,
//! so what may go into one is narrow on purpose: see [`token`].

use serde_json::{Value, json};

/// `service.name`: the stable product name. Never change it; a new value
/// creates a second app on the dashboard.
pub const SERVICE_NAME: &str = "irondocuments";

/// The coarse class of a span, sent as `event.type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventType {
    /// A process started: the CLI, the MCP server or the reader.
    SessionStart,
    /// One CLI command or MCP tool call ran.
    Command,
    /// The reader did one of a few top-level actions.
    FeatureUsed,
    /// The process failed in a way no command reported (a panic).
    Error,
}

impl EventType {
    pub fn as_str(self) -> &'static str {
        match self {
            EventType::SessionStart => "session.start",
            EventType::Command => "command",
            EventType::FeatureUsed => "feature.used",
            EventType::Error => "error",
        }
    }
}

/// Sent as `severity`. The bridge does not read the OTel span status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warn,
    Error,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "INFO",
            Severity::Warn => "WARN",
            Severity::Error => "ERROR",
        }
    }
}

/// An attribute value. Strings get here only through [`token`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttrValue {
    Str(String),
    Int(i64),
    Bool(bool),
}

/// Whether `value` may be sent as a string attribute: 1 to 48 characters of
/// lowercase ASCII letters, digits, `_` and `-`.
///
/// Every string that reaches a span passes this, and it is deliberately too
/// narrow to carry a path (no `/`, `\` or `:`), a file name (no `.`), a URL,
/// an e-mail address, a sentence or an error message (no spaces, no capitals).
/// Callers also pick values from fixed lists (command names, tool names, format
/// ids), so this is the second guard, not the only one.
pub fn token(value: &str) -> Option<String> {
    let ok = (1..=48).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    ok.then(|| value.to_string())
}

/// A span name: a [`token`], or the event type's own name (`session.start`).
fn span_name(value: &str, event_type: EventType) -> Option<String> {
    token(value).or_else(|| (value == event_type.as_str()).then(|| value.to_string()))
}

/// One span: one thing that happened, never what it happened to.
#[derive(Debug, Clone)]
pub struct Span {
    name: String,
    event_type: EventType,
    severity: Severity,
    start_unix_nano: u64,
    end_unix_nano: u64,
    attributes: Vec<(&'static str, AttrValue)>,
}

impl Span {
    /// A span named `name`, starting and ending now. A name that [`token`]
    /// refuses becomes `other`, unless it is the event type's own name.
    pub fn new(event_type: EventType, name: &str) -> Span {
        let now = unix_nanos(std::time::SystemTime::now());
        Span {
            name: span_name(name, event_type).unwrap_or_else(|| "other".into()),
            event_type,
            severity: Severity::Info,
            start_unix_nano: now,
            end_unix_nano: now,
            attributes: Vec::new(),
        }
    }

    pub fn severity(mut self, severity: Severity) -> Span {
        self.severity = severity;
        self
    }

    /// Start and end times. The server derives the duration from these.
    pub fn timed(mut self, start: std::time::SystemTime, end: std::time::SystemTime) -> Span {
        self.start_unix_nano = unix_nanos(start);
        self.end_unix_nano = unix_nanos(end).max(self.start_unix_nano);
        self
    }

    /// A string attribute, dropped if [`token`] refuses it. `key` is static so
    /// that only keys written in this code are ever sent.
    pub fn str(mut self, key: &'static str, value: &str) -> Span {
        if let Some(value) = token(value) {
            self.set(key, AttrValue::Str(value));
        }
        self
    }

    pub fn int(mut self, key: &'static str, value: i64) -> Span {
        self.set(key, AttrValue::Int(value));
        self
    }

    pub fn bool(mut self, key: &'static str, value: bool) -> Span {
        self.set(key, AttrValue::Bool(value));
        self
    }

    fn set(&mut self, key: &'static str, value: AttrValue) {
        match self.attributes.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = value,
            None => self.attributes.push((key, value)),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn event_type(&self) -> EventType {
        self.event_type
    }

    pub fn attributes(&self) -> &[(&'static str, AttrValue)] {
        &self.attributes
    }
}

/// The resource: who sent the batch. Set once per request.
#[derive(Debug, Clone)]
pub struct Resource {
    pub service_version: String,
    /// `windows`, `linux` or `macos` (`std::env::consts::OS`).
    pub os_type: &'static str,
    /// `x86_64` or `aarch64` (`std::env::consts::ARCH`).
    pub host_arch: &'static str,
    /// `en_US` form, or `None` when it cannot be read.
    pub locale: Option<String>,
    pub install_id: String,
}

impl Resource {
    /// This process's resource for `install_id`.
    pub fn current(service_version: &str, install_id: &str) -> Resource {
        Resource {
            service_version: service_version.to_string(),
            os_type: std::env::consts::OS,
            host_arch: std::env::consts::ARCH,
            locale: super::locale::detect(),
            install_id: install_id.to_string(),
        }
    }
}

/// The per-process context every span carries.
#[derive(Debug, Clone)]
pub struct SessionIds {
    /// `session.id`: random, per process, 32 hex digits.
    pub session_id: String,
    /// One trace per process; each span is a root span in it.
    pub trace_id: [u8; 16],
}

impl SessionIds {
    pub fn new() -> SessionIds {
        let trace_id = super::random::bytes16();
        SessionIds {
            session_id: hex(&trace_id),
            trace_id,
        }
    }
}

impl Default for SessionIds {
    fn default() -> Self {
        SessionIds::new()
    }
}

/// The OTLP/JSON body for `spans`, exactly as POSTed to `/v1/traces`.
pub fn traces_body(resource: &Resource, ids: &SessionIds, spans: &[Span]) -> String {
    let mut resource_attrs = vec![
        kv_str("service.name", SERVICE_NAME),
        kv_str("service.version", &resource.service_version),
        kv_str("os.type", resource.os_type),
        kv_str("host.arch", resource.host_arch),
    ];
    if let Some(locale) = &resource.locale {
        resource_attrs.push(kv_str("telemetry.locale", locale));
    }
    resource_attrs.push(kv_str("telemetry.install_id", &resource.install_id));

    let spans: Vec<Value> = spans
        .iter()
        .map(|span| {
            let mut attrs = vec![
                kv_str("event.type", span.event_type.as_str()),
                kv_str("severity", span.severity.as_str()),
                kv_str("session.id", &ids.session_id),
            ];
            attrs.extend(span.attributes.iter().map(|(key, value)| kv(key, value)));
            json!({
                "traceId": hex(&ids.trace_id),
                "spanId": hex(&super::random::bytes8()),
                "name": span.name,
                "kind": 1,
                "startTimeUnixNano": span.start_unix_nano.to_string(),
                "endTimeUnixNano": span.end_unix_nano.to_string(),
                "attributes": attrs,
            })
        })
        .collect();

    json!({
        "resourceSpans": [{
            "resource": { "attributes": resource_attrs },
            "scopeSpans": [{
                "scope": { "name": SERVICE_NAME, "version": resource.service_version },
                "spans": spans,
            }],
        }],
    })
    .to_string()
}

fn kv_str(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}

fn kv(key: &str, value: &AttrValue) -> Value {
    let value = match value {
        AttrValue::Str(s) => json!({ "stringValue": s }),
        // OTLP/JSON writes 64-bit integers as strings.
        AttrValue::Int(i) => json!({ "intValue": i.to_string() }),
        AttrValue::Bool(b) => json!({ "boolValue": b }),
    };
    json!({ "key": key, "value": value })
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn unix_nanos(at: std::time::SystemTime) -> u64 {
    at.duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// A coarse size class for a document of `bytes`, never the size itself.
pub fn size_bucket(bytes: u64) -> &'static str {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    match bytes {
        b if b < 100 * KB => "under-100kb",
        b if b < MB => "100kb-1mb",
        b if b < 10 * MB => "1mb-10mb",
        b if b < 100 * MB => "10mb-100mb",
        _ => "over-100mb",
    }
}

/// The format id for a document path, from its extension, if the extension is
/// one this engine reads or writes. Only the id from this fixed list is ever
/// sent; the path and the name never are.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn resource() -> Resource {
        Resource {
            service_version: "1.2.3".into(),
            os_type: "windows",
            host_arch: "x86_64",
            locale: Some("en_US".into()),
            install_id: "0f8fad5b-d9cb-469f-a165-70867728950e".into(),
        }
    }

    fn attr<'a>(list: &'a Value, key: &str) -> Option<&'a Value> {
        list.as_array()?
            .iter()
            .find(|kv| kv["key"] == key)
            .map(|kv| &kv["value"])
    }

    #[test]
    fn the_body_is_otlp_json_with_every_required_attribute() {
        let ids = SessionIds::new();
        let span = Span::new(EventType::Command, "convert")
            .severity(Severity::Error)
            .str("surface", "cli")
            .str("outcome", "failure")
            .int("count", 3)
            .bool("flag", true);
        let body: Value = serde_json::from_str(&traces_body(&resource(), &ids, &[span])).unwrap();

        let rs = &body["resourceSpans"][0];
        let res = &rs["resource"]["attributes"];
        assert_eq!(
            attr(res, "service.name").unwrap()["stringValue"],
            "irondocuments"
        );
        assert_eq!(
            attr(res, "service.version").unwrap()["stringValue"],
            "1.2.3"
        );
        assert_eq!(attr(res, "os.type").unwrap()["stringValue"], "windows");
        assert_eq!(attr(res, "host.arch").unwrap()["stringValue"], "x86_64");
        assert_eq!(
            attr(res, "telemetry.locale").unwrap()["stringValue"],
            "en_US"
        );
        assert_eq!(
            attr(res, "telemetry.install_id").unwrap()["stringValue"],
            "0f8fad5b-d9cb-469f-a165-70867728950e"
        );

        let scope = &rs["scopeSpans"][0];
        assert_eq!(scope["scope"]["name"], "irondocuments");
        let span = &scope["spans"][0];
        assert_eq!(span["name"], "convert");
        assert_eq!(span["kind"], 1);
        let trace = span["traceId"].as_str().unwrap();
        let id = span["spanId"].as_str().unwrap();
        assert_eq!(trace.len(), 32);
        assert_eq!(id.len(), 16);
        assert!(
            trace
                .bytes()
                .chain(id.bytes())
                .all(|b| b.is_ascii_hexdigit())
        );
        assert_eq!(trace, ids.session_id);
        // Times are decimal strings of Unix nanoseconds.
        let start: u64 = span["startTimeUnixNano"].as_str().unwrap().parse().unwrap();
        let end: u64 = span["endTimeUnixNano"].as_str().unwrap().parse().unwrap();
        assert!(start > 1_600_000_000_000_000_000 && end >= start);

        let a = &span["attributes"];
        assert_eq!(attr(a, "event.type").unwrap()["stringValue"], "command");
        assert_eq!(attr(a, "severity").unwrap()["stringValue"], "ERROR");
        assert_eq!(
            attr(a, "session.id").unwrap()["stringValue"],
            ids.session_id
        );
        assert_eq!(attr(a, "surface").unwrap()["stringValue"], "cli");
        assert_eq!(attr(a, "count").unwrap()["intValue"], "3");
        assert_eq!(attr(a, "flag").unwrap()["boolValue"], true);
    }

    #[test]
    fn an_unknown_locale_is_omitted_not_sent_empty() {
        let mut r = resource();
        r.locale = None;
        let body = traces_body(&r, &SessionIds::new(), &[]);
        assert!(!body.contains("telemetry.locale"));
    }

    #[test]
    fn every_event_type_and_severity_is_the_conventions_spelling() {
        assert_eq!(EventType::SessionStart.as_str(), "session.start");
        assert_eq!(EventType::Command.as_str(), "command");
        assert_eq!(EventType::FeatureUsed.as_str(), "feature.used");
        assert_eq!(EventType::Error.as_str(), "error");
        assert_eq!(Severity::Info.as_str(), "INFO");
        assert_eq!(Severity::Warn.as_str(), "WARN");
        assert_eq!(Severity::Error.as_str(), "ERROR");
    }

    #[test]
    fn nothing_path_like_reaches_an_attribute_or_a_name() {
        let hostile = [
            "C:\\Users\\someone\\secret.pdf",
            "/home/someone/plan.docx",
            "plan.docx",
            "report",
            "Report",
            "https://example.com/x?y=1",
            "someone@example.com",
            "No such file or directory (os error 2)",
            "..",
            "a b",
            "",
            &"x".repeat(49),
        ];
        for value in hostile {
            if value == "report" {
                // A bare lowercase word is a valid token; the call sites only
                // ever pass names from fixed lists, never user input.
                continue;
            }
            assert_eq!(token(value), None, "{value:?}");
            let span = Span::new(EventType::Command, value).str("k", value);
            assert_eq!(span.name(), "other", "{value:?}");
            assert!(span.attributes().is_empty(), "{value:?}");
        }
        let body = traces_body(
            &resource(),
            &SessionIds::new(),
            &hostile
                .iter()
                .map(|v| Span::new(EventType::FeatureUsed, v).str("v", v))
                .collect::<Vec<_>>(),
        );
        for needle in [
            "\\\\", "/home", "secret", "plan", "@", "os error", "example",
        ] {
            assert!(!body.contains(needle), "{needle} leaked into {body}");
        }
        assert_eq!(token("create_notebook").as_deref(), Some("create_notebook"));
        assert_eq!(
            span_name("session.start", EventType::SessionStart).as_deref(),
            Some("session.start")
        );
        assert_eq!(span_name("session.start", EventType::Command), None);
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
        assert_eq!(size_bucket(5 * 1024 * 1024), "1mb-10mb");
        assert_eq!(size_bucket(50 * 1024 * 1024), "10mb-100mb");
        assert_eq!(size_bucket(u64::MAX), "over-100mb");
        for bucket in [
            "under-100kb",
            "100kb-1mb",
            "1mb-10mb",
            "10mb-100mb",
            "over-100mb",
        ] {
            assert!(token(bucket).is_some());
        }
    }
}
