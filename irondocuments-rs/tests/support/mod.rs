// SPDX-License-Identifier: AGPL-3.0-or-later
//! Harness for tests that drive the real surfaces rather than the library.
//!
//! The CLI is the built `irondoc` binary, run as a child process. MCP is the
//! same binary in `irondoc mcp`, spoken to over newline-delimited JSON-RPC on
//! its stdin and stdout, with its served root set through `APDF_MCP_ROOTS`.
//! A test that goes through [`Surface`] therefore exercises argument parsing,
//! sandboxing, output paths and the wire format, not only the engine.
//!
//! Included from each test file with `mod support;`. Not every test uses every
//! item, hence the blanket allow.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn irondoc() -> &'static str {
    env!("CARGO_BIN_EXE_irondoc")
}

/// A private directory for one test, removed when the test ends.
pub struct Scratch {
    root: PathBuf,
    next: u32,
}

impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("irondoc-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create scratch directory");
        Scratch { root, next: 0 }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A path that has not been handed out before in this test.
    pub fn path(&mut self, name: &str) -> PathBuf {
        self.next += 1;
        self.root.join(format!("{:03}-{name}", self.next))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// One way of reaching the engine. Each method is one command as a client
/// would issue it. `Err` carries the surface's own refusal text.
pub trait Surface {
    fn label(&self) -> &'static str;
    /// Write `source` as `to` (adf, docx, xlsx, ...) at `output`.
    fn convert(&mut self, source: &Path, to: &str, output: &Path) -> Result<Value, String>;
    /// The edit state of `file`: revision, sections, and workbook when present.
    fn state(&mut self, file: &Path) -> Result<Value, String>;
    /// Apply one transaction to `source` and write the result as ADF to
    /// `output`. Returns the surface's response, which holds `receipt`.
    fn transact(&mut self, source: &Path, request: &Value, output: &Path) -> Result<Value, String>;
    fn search(&mut self, file: &Path, query: &str) -> Result<Value, String>;
    /// Verify a prose citation by node, `{"counter": n, "actor": n}`.
    fn verify_node(&mut self, file: &Path, text: &str, node: &Value) -> Result<Value, String>;
}

/// The CLI surface: one `irondoc` process per command.
pub struct Cli {
    dir: PathBuf,
    requests: u32,
}

impl Cli {
    pub fn new(scratch: &Scratch) -> Cli {
        Cli {
            dir: scratch.root().to_path_buf(),
            requests: 0,
        }
    }
}

/// Run `irondoc` and return (success, stdout, stderr).
pub fn run_cli(args: &[&str]) -> (bool, String, String) {
    let output = Command::new(irondoc())
        .args(args)
        .output()
        .expect("spawn irondoc");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn cli_json(args: &[&str]) -> Result<Value, String> {
    let (ok, stdout, stderr) = run_cli(args);
    if !ok {
        return Err(stderr.trim().trim_start_matches("Error: ").to_string());
    }
    serde_json::from_str(&stdout).map_err(|e| format!("CLI output is not JSON: {e}"))
}

impl Surface for Cli {
    fn label(&self) -> &'static str {
        "CLI"
    }

    fn convert(&mut self, source: &Path, to: &str, output: &Path) -> Result<Value, String> {
        let (ok, _, stderr) = run_cli(&[
            "convert",
            path_str(source),
            "--to",
            to,
            "-o",
            path_str(output),
        ]);
        if ok {
            Ok(json!({ "path": path_str(output) }))
        } else {
            Err(stderr.trim().to_string())
        }
    }

    fn state(&mut self, file: &Path) -> Result<Value, String> {
        cli_json(&["state", path_str(file)])
    }

    fn transact(&mut self, source: &Path, request: &Value, output: &Path) -> Result<Value, String> {
        self.requests += 1;
        let request_path = self.dir.join(format!("request-{}.json", self.requests));
        std::fs::write(&request_path, serde_json::to_vec_pretty(request).unwrap())
            .expect("write request file");
        cli_json(&[
            "transaction",
            path_str(source),
            "--request",
            path_str(&request_path),
            "--output",
            path_str(output),
        ])
    }

    fn search(&mut self, file: &Path, query: &str) -> Result<Value, String> {
        cli_json(&["search", path_str(file), query, "--json"])
    }

    fn verify_node(&mut self, file: &Path, text: &str, node: &Value) -> Result<Value, String> {
        // `verify` exits non-zero for anything but a match, and still prints
        // the verdict, so the JSON is read whatever the status.
        let spec = node_spec(node);
        let (_, stdout, stderr) =
            run_cli(&["verify", path_str(file), text, "--node", &spec, "--json"]);
        serde_json::from_str(&stdout).map_err(|_| stderr.trim().to_string())
    }
}

/// The MCP surface: one long-lived `irondoc mcp` process per test.
pub struct Mcp {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Mcp {
    /// Start the server with `root` as its only served directory.
    pub fn spawn(root: &Path) -> Mcp {
        Mcp::spawn_in(&[root])
    }

    /// Start the server with every directory in `roots` served.
    pub fn spawn_in(roots: &[&Path]) -> Mcp {
        let mut child = Command::new(irondoc())
            .arg("mcp")
            .env(
                "APDF_MCP_ROOTS",
                std::env::join_paths(roots).expect("served roots join"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn irondoc mcp");
        let stdin = child.stdin.take().expect("mcp stdin");
        let stdout = BufReader::new(child.stdout.take().expect("mcp stdout"));
        let mut mcp = Mcp {
            child,
            stdin,
            stdout,
            next_id: 1,
        };
        let initialized = mcp.rpc(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "irondoc-tests", "version": "0" }
            }),
        );
        assert_eq!(
            initialized["result"]["serverInfo"]["name"], "irondocuments",
            "irondoc mcp did not identify itself"
        );
        mcp
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{message}").expect("write JSON-RPC request");
        self.stdin.flush().expect("flush JSON-RPC request");
        let mut line = String::new();
        let read = self
            .stdout
            .read_line(&mut line)
            .expect("read JSON-RPC response");
        assert!(read > 0, "irondoc mcp closed its stdout");
        let response: Value = serde_json::from_str(&line).expect("response is JSON");
        assert_eq!(response["id"], id, "response id matches request");
        response
    }

    /// Call a tool. A tool error arrives as `Err` with the server's text; a
    /// success is the JSON the tool returned, or its text when that is not JSON.
    pub fn tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        let response = self.rpc(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if response["result"]["isError"] == json!(true) {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Surface for Mcp {
    fn label(&self) -> &'static str {
        "MCP"
    }

    fn convert(&mut self, source: &Path, to: &str, output: &Path) -> Result<Value, String> {
        self.tool(
            "convert",
            json!({ "path": path_str(source), "to": to, "output": path_str(output) }),
        )
    }

    fn state(&mut self, file: &Path) -> Result<Value, String> {
        self.tool("edit_state", json!({ "path": path_str(file) }))
    }

    fn transact(&mut self, source: &Path, request: &Value, output: &Path) -> Result<Value, String> {
        self.tool(
            "execute_transaction",
            json!({
                "path": path_str(source),
                "transaction": request,
                "output": path_str(output)
            }),
        )
    }

    fn search(&mut self, file: &Path, query: &str) -> Result<Value, String> {
        self.tool("search", json!({ "path": path_str(file), "query": query }))
    }

    fn verify_node(&mut self, file: &Path, text: &str, node: &Value) -> Result<Value, String> {
        self.tool(
            "verify",
            json!({ "path": path_str(file), "text": text, "node": node }),
        )
    }
}

pub fn path_str(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

/// A node as the CLI's `--node` argument spells it: `counter:actor`.
pub fn node_spec(node: &Value) -> String {
    format!("{}:{}", node["counter"], node["actor"])
}

/// The receipt inside a transaction response.
pub fn receipt(response: &Value) -> &Value {
    &response["receipt"]
}

/// Every `text` string in a value, in document order, joined with spaces.
pub fn text_of(value: &Value) -> String {
    let mut out = String::new();
    collect_text(value, &mut out);
    out
}

fn collect_text(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get("text") {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(text);
            }
            for child in map.values() {
                collect_text(child, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_text(item, out)),
        _ => {}
    }
}
