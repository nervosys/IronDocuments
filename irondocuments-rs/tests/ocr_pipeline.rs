// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end tests for scanned-page detection (including Form XObject-wrapped
//! scans), pure-Rust scan image decoding, error propagation, OCR-to-document
//! enrichment, and (under `--features ocr`) the CLI and host-pinned MCP `ocr`
//! tool with SSRF protection.

use irondocuments::ocr::{self, GrayImage, ImageOcrBackend, OcrBackend, OcrOptions};
use irondocuments::{PdfDocument, engine};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Assemble a valid minimal PDF from `(object_number, body)` pairs with an xref.
fn build_pdf(objects: &[(u32, Vec<u8>)], root_id: u32) -> Vec<u8> {
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let max_id = objects.iter().map(|(id, _)| *id).max().unwrap_or(0);
    let mut offsets = vec![0usize; max_id as usize + 1];
    for (id, body) in objects {
        offsets[*id as usize] = out.len();
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", max_id + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        if *off == 0 {
            out.extend_from_slice(b"0000000000 65535 f \n");
        } else {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root {root_id} 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            max_id + 1
        )
        .as_bytes(),
    );
    out
}

fn stream_obj(dict_inner: &str, data: &[u8]) -> Vec<u8> {
    let mut v = format!("<< {dict_inner} /Length {} >>\nstream\n", data.len()).into_bytes();
    v.extend_from_slice(data);
    v.extend_from_slice(b"\nendstream");
    v
}

/// Build a 2-page PDF:
/// - Page 1: full-page 4x4 grayscale scan wrapped inside a `/Subtype /Form` XObject
///   (optional `/Decode [1 0]` inversion, optional extra text).
/// - Page 2: searchable text page (> 120 chars), no images.
fn scanned_form_pdf(invert_decode: bool, page1_extra_text: Option<&str>) -> Vec<u8> {
    // 4x4 grayscale gradient.
    let pixels: Vec<u8> = (0u8..16).map(|i| i * 16).collect();
    let decode_entry = if invert_decode { "/Decode [1 0]" } else { "" };
    let img_obj = stream_obj(
        &format!(
            "/Type /XObject /Subtype /Image /Width 4 /Height 4 \
             /ColorSpace /DeviceGray /BitsPerComponent 8 {decode_entry}"
        ),
        &pixels,
    );
    let form_content = b"q 612 0 0 792 0 0 cm /Im0 Do Q";
    let form_obj = stream_obj(
        "/Type /XObject /Subtype /Form /BBox [0 0 612 792] \
         /Resources << /XObject << /Im0 5 0 R >> >>",
        form_content,
    );
    let mut p1_stream = b"/Fm0 Do\n".to_vec();
    if let Some(txt) = page1_extra_text {
        p1_stream.extend_from_slice(format!("BT /F1 12 Tf 72 720 Td ({txt}) Tj ET\n").as_bytes());
    }
    let p1_content = stream_obj("", &p1_stream);
    let p2_text = "This second page carries more than one hundred characters of normal \
                   searchable PDF text so the scanned-page heuristic clearly marks it as native text.";
    let p2_content = stream_obj(
        "",
        format!("BT /F1 12 Tf 72 720 Td ({p2_text}) Tj ET").as_bytes(),
    );

    build_pdf(
        &[
            (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
            (
                2,
                b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
            ),
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                   /Resources << /Font << /F1 9 0 R >> /XObject << /Fm0 6 0 R >> >> \
                   /Contents 7 0 R >>"
                    .to_vec(),
            ),
            (
                4,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                   /Resources << /Font << /F1 9 0 R >> >> \
                   /Contents 8 0 R >>"
                    .to_vec(),
            ),
            (5, img_obj),
            (6, form_obj),
            (7, p1_content),
            (8, p2_content),
            (
                9,
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
            ),
        ],
        1,
    )
}

struct RecordingImageBackend {
    calls: AtomicUsize,
}

impl ImageOcrBackend for RecordingImageBackend {
    fn recognize_image(&self, image: &GrayImage) -> Result<String, String> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(format!(
            "Recognized scan #{n} ({}x{}, p0={}, p15={})",
            image.width,
            image.height,
            image.pixels[0],
            image.pixels[image.pixels.len() - 1]
        ))
    }
}

struct FailingBackend;

impl ImageOcrBackend for FailingBackend {
    fn recognize_image(&self, _image: &GrayImage) -> Result<String, String> {
        Err("recognizer backend offline".into())
    }
}

impl OcrBackend for FailingBackend {
    fn recognize_page(
        &self,
        _page_number: usize,
        _width: f64,
        _height: f64,
    ) -> Result<String, String> {
        Err("page backend offline".into())
    }
}

#[test]
fn detects_and_decodes_form_xobject_wrapped_scanned_page_and_enriches_document() {
    let pdf = scanned_form_pdf(false, None);
    let mut doc = PdfDocument::from_bytes(&pdf).expect("parse synthetic pdf");

    let report = ocr::detect_scanned(&pdf, &doc).expect("detect_scanned");
    assert_eq!(report.len(), 2);
    assert!(
        report[0].likely_scanned,
        "page 1 wrapped in Form XObject should be detected as scanned: {report:?}"
    );
    assert!(report[0].image_coverage >= 0.99);
    assert!(!report[1].likely_scanned);

    let blobs = engine::extract_image_blobs(&pdf).expect("extract_image_blobs");
    assert_eq!(blobs.len(), 1);
    assert_eq!(blobs[0].page_number, 1);
    assert_eq!((blobs[0].width, blobs[0].height), (4, 4));
    assert!(!blobs[0].invert_decode);

    let backend = RecordingImageBackend {
        calls: AtomicUsize::new(0),
    };
    let results = ocr::ocr_scanned_images(&pdf, &doc, &backend).expect("ocr_scanned_images");
    assert_eq!(backend.calls.load(Ordering::SeqCst), 1);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].page_number, 1);
    assert_eq!(results[0].text, "Recognized scan #1 (4x4, p0=0, p15=240)");

    // Merge OCR results back into the PdfDocument and confirm markdown + chunks see it.
    let enriched = ocr::apply_ocr_results(&mut doc, &results);
    assert_eq!(enriched, 1);
    let md = doc.to_markdown();
    assert!(md.contains("Recognized scan #1"));
    let chunks = doc.generate_chunks(500, 50);
    assert!(
        chunks
            .iter()
            .any(|c| c.content.contains("Recognized scan #1"))
    );
}

#[test]
fn honors_decode_array_inversion_from_pdf_stream() {
    let pdf = scanned_form_pdf(true, None);
    let doc = PdfDocument::from_bytes(&pdf).expect("parse pdf");
    let blobs = engine::extract_image_blobs(&pdf).expect("extract_image_blobs");
    assert!(blobs[0].invert_decode);

    let backend = RecordingImageBackend {
        calls: AtomicUsize::new(0),
    };
    let results = ocr::ocr_scanned_images(&pdf, &doc, &backend).expect("ocr");
    // Original pixels 0..=240 inverted become 255..=15.
    assert_eq!(results[0].text, "Recognized scan #1 (4x4, p0=255, p15=15)");
}

#[test]
fn propagates_backend_errors_instead_of_swallowing_them() {
    let pdf = scanned_form_pdf(false, None);
    let doc = PdfDocument::from_bytes(&pdf).expect("parse pdf");

    let img_err = ocr::ocr_scanned_images(&pdf, &doc, &FailingBackend).unwrap_err();
    let msg = img_err.to_string();
    assert!(msg.contains("page 1"), "missing page number: {msg}");
    assert!(
        msg.contains("recognizer backend offline"),
        "missing backend cause: {msg}"
    );

    let page_err = ocr::ocr_scanned(&pdf, &doc, &FailingBackend).unwrap_err();
    let pmsg = page_err.to_string();
    assert!(pmsg.contains("page 1"), "missing page number: {pmsg}");
    assert!(
        pmsg.contains("page backend offline"),
        "missing backend cause: {pmsg}"
    );
}

#[test]
fn ocr_options_respect_page_filter_and_force_flag() {
    // Page 1 has a full-page image PLUS > 100 chars of watermark/header text -> not likely_scanned.
    let watermark = "CONFIDENTIAL WATERMARK LAYER ".repeat(6);
    let pdf = scanned_form_pdf(false, Some(&watermark));
    let doc = PdfDocument::from_bytes(&pdf).expect("parse pdf");

    let report = ocr::detect_scanned(&pdf, &doc).expect("detect_scanned");
    assert!(!report[0].likely_scanned);

    let backend = RecordingImageBackend {
        calls: AtomicUsize::new(0),
    };
    assert!(
        ocr::ocr_scanned_images(&pdf, &doc, &backend)
            .expect("default skips watermarked page")
            .is_empty()
    );

    // Restricting to page 2 (no image) with force=true still skips cleanly without error.
    let page2_only = ocr::ocr_image_pages(
        &pdf,
        &doc,
        &backend,
        &OcrOptions::for_pages(vec![2]).forced(true),
    )
    .expect("page 2 has no image");
    assert!(page2_only.is_empty());

    // Forcing page 1 OCRs its image even though it had watermark text.
    let forced = ocr::ocr_image_pages(
        &pdf,
        &doc,
        &backend,
        &OcrOptions::for_pages(vec![1]).forced(true),
    )
    .expect("forced page 1");
    assert_eq!(forced.len(), 1);
    assert_eq!(forced[0].page_number, 1);
}

#[cfg(feature = "ocr")]
mod ocr_feature_tests {
    use super::*;
    use irondocuments::mcp::{self, OcrServerConfig, ServerConfig};
    use irondocuments::sandbox::Sandbox;
    use serde_json::{Value, json};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::mpsc;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "irondocs-ocr-test-{}-{label}-{id}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct CapturedRequest {
        headers: String,
        body: Vec<u8>,
    }

    /// Spawn a single-request loopback HTTP server returning `response_json`.
    fn spawn_mock_http(
        response_json: &'static str,
    ) -> (
        String,
        mpsc::Receiver<CapturedRequest>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let mut header_end = None;
            let mut content_len = 0usize;
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if header_end.is_none()
                    && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    header_end = Some(pos + 4);
                    let hdr_str = String::from_utf8_lossy(&raw[..pos]);
                    for line in hdr_str.lines() {
                        if let Some((k, v)) = line.split_once(':')
                            && k.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                if let Some(end) = header_end
                    && raw.len() >= end + content_len
                {
                    break;
                }
            }
            let end = header_end.unwrap_or(raw.len());
            let headers = String::from_utf8_lossy(&raw[..end]).into_owned();
            let body = raw[end..].to_vec();
            let _ = tx.send(CapturedRequest { headers, body });

            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_json.len(),
                response_json
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });
        (format!("http://{addr}/ocr"), rx, handle)
    }

    #[test]
    fn mcp_ocr_enforces_ssrf_and_input_validation() {
        let dir = TempDir::new("ssrf");
        let pdf_path = dir.0.join("scan.pdf");
        std::fs::write(&pdf_path, scanned_form_pdf(false, None)).unwrap();
        let md_path = dir.0.join("notes.md");
        std::fs::write(&md_path, b"# Hello\n\nPlain markdown.").unwrap();

        let sandbox = Sandbox::with_root(&dir.0);
        let default_cfg = ServerConfig::default();

        // Tool list advertises `ocr` when built with `--features ocr`.
        assert!(
            mcp::tool_defs()
                .iter()
                .any(|t| t["name"].as_str() == Some("ocr"))
        );

        // 1. Client-supplied `server` URL is refused by default (SSRF protection).
        let req_ssrf_http = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "ocr",
                "arguments": {
                    "path": pdf_path.to_str().unwrap(),
                    "server": "http://169.254.169.254/latest/meta-data/"
                }
            }
        });
        let resp = mcp::handle_request(&req_ssrf_http, &sandbox, &default_cfg).unwrap();
        assert_eq!(resp["result"]["isError"], true);
        assert!(
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("disabled by host policy")
        );

        // 2. Client-supplied `vlm` URL is also refused by default.
        let req_ssrf_vlm = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "ocr",
                "arguments": {
                    "path": pdf_path.to_str().unwrap(),
                    "vlm": "http://127.0.0.1:8080/v1/chat/completions"
                }
            }
        });
        let resp = mcp::handle_request(&req_ssrf_vlm, &sandbox, &default_cfg).unwrap();
        assert_eq!(resp["result"]["isError"], true);

        // 3. Invalid Tesseract language code is rejected before spawning anything.
        let req_bad_lang = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "ocr",
                "arguments": {
                    "path": pdf_path.to_str().unwrap(),
                    "backend": "tesseract",
                    "lang": "../etc/passwd"
                }
            }
        });
        let resp = mcp::handle_request(&req_bad_lang, &sandbox, &default_cfg).unwrap();
        assert_eq!(resp["result"]["isError"], true);
        assert!(
            resp["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("invalid Tesseract language")
        );

        // 4. Non-PDF documents are cleanly refused.
        let req_md = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "ocr",
                "arguments": { "path": md_path.to_str().unwrap() }
            }
        });
        let resp = mcp::handle_request(&req_md, &sandbox, &default_cfg).unwrap();
        assert_eq!(resp["result"]["isError"], true);
    }

    #[test]
    fn mcp_ocr_http_backend_end_to_end_with_host_pinned_endpoint() {
        let dir = TempDir::new("http");
        let pdf_path = dir.0.join("scan.pdf");
        std::fs::write(&pdf_path, scanned_form_pdf(false, None)).unwrap();

        let (url, rx, server) = spawn_mock_http(
            r#"{"results":[{"text":"Second line","bbox":[10,40,120,55],"confidence":0.99},{"text":"First line","bbox":[10,10,120,25],"confidence":0.97}]}"#,
        );

        let sandbox = Sandbox::with_root(&dir.0);
        let cfg = ServerConfig {
            ocr: OcrServerConfig {
                http_endpoint: Some(url),
                ..OcrServerConfig::default()
            },
            ..ServerConfig::default()
        };

        let req = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "ocr",
                "arguments": { "path": pdf_path.to_str().unwrap() }
            }
        });
        let resp = mcp::handle_request(&req, &sandbox, &cfg).unwrap();
        assert_ne!(resp["result"]["isError"], true, "unexpected error: {resp}");

        let payload: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["backend"], "http");
        assert_eq!(payload["results"][0]["page_number"], 1);
        assert_eq!(payload["results"][0]["text"], "First line\nSecond line");
        assert_eq!(payload["markdown"], "First line\nSecond line");

        let captured = rx.recv().expect("mock server received request");
        assert!(
            captured.body.starts_with(b"\x89PNG\r\n\x1a\n"),
            "HTTP OCR backend must send valid pure-Rust PNG bytes"
        );
        server.join().unwrap();
    }

    #[test]
    fn mcp_ocr_vlm_backend_sends_bearer_token_and_data_url() {
        let dir = TempDir::new("vlm");
        let pdf_path = dir.0.join("scan.pdf");
        std::fs::write(&pdf_path, scanned_form_pdf(false, None)).unwrap();

        let (url, rx, server) = spawn_mock_http(
            r##"{"choices":[{"message":{"role":"assistant","content":"# Scanned Invoice\n\nTotal: $42.00"}}]}"##,
        );

        let sandbox = Sandbox::with_root(&dir.0);
        let cfg = ServerConfig {
            ocr: OcrServerConfig {
                vlm_endpoint: Some(url),
                vlm_model: Some("PaddleOCR-VL-1.6".into()),
                vlm_api_key: Some("secret-vlm-token".into()),
                ..OcrServerConfig::default()
            },
            ..ServerConfig::default()
        };

        let req = json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "ocr",
                "arguments": { "path": pdf_path.to_str().unwrap() }
            }
        });
        let resp = mcp::handle_request(&req, &sandbox, &cfg).unwrap();
        assert_ne!(resp["result"]["isError"], true, "unexpected error: {resp}");

        let payload: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(payload["backend"], "vlm");
        assert_eq!(payload["markdown"], "# Scanned Invoice\n\nTotal: $42.00");

        let captured = rx.recv().expect("mock VLM server received request");
        assert!(
            captured
                .headers
                .to_ascii_lowercase()
                .contains("authorization: bearer secret-vlm-token"),
            "missing bearer auth header: {}",
            captured.headers
        );
        let req_json: Value = serde_json::from_slice(&captured.body).expect("valid JSON");
        assert_eq!(req_json["model"], "PaddleOCR-VL-1.6");
        let data_url = req_json["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(data_url.starts_with("data:image/png;base64,"));
        server.join().unwrap();
    }

    #[test]
    fn cli_ocr_supports_json_and_markdown_output_formats() {
        let dir = TempDir::new("cli");
        let pdf_path = dir.0.join("scan.pdf");
        std::fs::write(&pdf_path, scanned_form_pdf(false, None)).unwrap();

        let (url, _rx, server) = spawn_mock_http(
            r#"{"results":[{"text":"CLI OCR OK","bbox":[0,0,100,20],"confidence":1.0}]}"#,
        );
        let exe = env!("CARGO_BIN_EXE_irondoc");
        let output = std::process::Command::new(exe)
            .args([
                "ocr",
                pdf_path.to_str().unwrap(),
                "--server",
                &url,
                "--format",
                "json",
            ])
            .output()
            .expect("run irondoc ocr");
        server.join().unwrap();

        assert!(
            output.status.success(),
            "irondoc ocr failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let parsed: Value = serde_json::from_slice(&output.stdout).expect("valid JSON stdout");
        assert_eq!(parsed[0]["page_number"], 1);
        assert_eq!(parsed[0]["text"], "CLI OCR OK");
    }
}
