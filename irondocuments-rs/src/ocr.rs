// SPDX-License-Identifier: AGPL-3.0-or-later
//! Scanned-page detection, pure-Rust scan image decoding, and pluggable OCR.
//!
//! Deterministic detection of image-dominated pages with little or no
//! extractable text (i.e. scans), pure-Rust decoding of embedded PDF scan
//! images (JPEG, JPEG 2000, CCITT Group 3/4, JBIG2, Indexed, Gray, RGB, CMYK),
//! PNG encoding, and the [`OcrBackend`] / [`ImageOcrBackend`] traits are always
//! available with zero extra dependencies.
//!
//! Enabling the optional `ocr` cargo feature adds ready-to-use recognizer
//! backends — [`TesseractCli`], [`HttpOcrBackend`] (PaddleOCR / EasyOCR
//! `/ocr`), and [`VlmOcrBackend`] (OpenAI-compatible `/v1/chat/completions`,
//! e.g. PaddleOCR-VL-1.6) — together with the `irondoc ocr` CLI command and
//! the host-controlled `ocr` MCP tool.

use crate::engine;
use crate::{PdfDocument, PdfError, TextBlock};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Whether the optional built-in OCR backends were compiled in (`ocr` feature).
pub const OCR_BUILTIN: bool = cfg!(feature = "ocr");

/// Upper bound on decoded pixels per OCR image (64 megapixels = 64 MiB gray)
/// to protect against decompression / allocation bombs in hostile PDFs.
pub const MAX_OCR_IMAGE_PIXELS: u64 = 64_000_000;

/// Per-page scan assessment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedPage {
    pub page_number: usize,
    /// Fraction of the page covered by raster images (0.0–1.0).
    pub image_coverage: f64,
    /// Extractable text characters on the page.
    pub text_chars: usize,
    /// Heuristic verdict: image-dominated with little text.
    pub likely_scanned: bool,
}

/// Result of running OCR over a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrResult {
    pub page_number: usize,
    pub text: String,
}

/// Controls which pages OCR targets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OcrOptions {
    /// Optional 1-based list of page numbers to restrict OCR to.
    /// `None` considers all pages in the document.
    pub pages: Option<Vec<usize>>,
    /// When `false` (default), only pages flagged `likely_scanned` are OCR'd.
    /// When `true`, every selected page is OCR'd even if it already carries
    /// partial text (e.g. headers, watermarks, or noisy OCR layers).
    pub force: bool,
}

impl OcrOptions {
    pub fn for_pages(pages: Vec<usize>) -> Self {
        Self {
            pages: Some(pages),
            force: false,
        }
    }

    pub fn forced(mut self, force: bool) -> Self {
        self.force = force;
        self
    }

    fn selects_page(&self, page: &ScannedPage) -> bool {
        if let Some(ref wanted) = self.pages
            && !wanted.contains(&page.page_number)
        {
            return false;
        }
        self.force || page.likely_scanned
    }
}

/// Parse a 1-based page specification such as `"3"`, `"1-5"`, or `"1,3-5,8"`
/// into a sorted, deduplicated list of page numbers bounded by `max_pages`.
pub fn parse_page_list(spec: &str, max_pages: usize) -> Result<Vec<usize>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err("empty page range".into());
    }
    if max_pages == 0 {
        return Ok(Vec::new());
    }
    let mut out = BTreeSet::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("invalid page range `{spec}`"));
        }
        if let Some((a, b)) = token.split_once('-') {
            let start: usize = a
                .trim()
                .parse()
                .map_err(|_| format!("invalid page number `{a}` in `{spec}`"))?;
            let end: usize = b
                .trim()
                .parse()
                .map_err(|_| format!("invalid page number `{b}` in `{spec}`"))?;
            if start == 0 || end == 0 || start > end {
                return Err(format!("invalid page range `{token}`"));
            }
            for p in start..=end.min(max_pages) {
                out.insert(p);
            }
        } else {
            let page: usize = token
                .parse()
                .map_err(|_| format!("invalid page number `{token}` in `{spec}`"))?;
            if page == 0 {
                return Err(format!("page numbers are 1-based (got `{token}`)"));
            }
            if page <= max_pages {
                out.insert(page);
            }
        }
    }
    Ok(out.into_iter().collect())
}

/// Validate a Tesseract `-l` language specification to prevent CLI option
/// confusion or path traversal (e.g. `-foo`, `../etc`, whitespace).
pub fn validate_tesseract_lang(lang: &str) -> Result<(), String> {
    if lang.is_empty() || lang.len() > 128 {
        return Err("Tesseract language must be 1–128 characters".into());
    }
    if lang.starts_with('-') {
        return Err(format!(
            "invalid Tesseract language `{lang}`: must not start with `-`"
        ));
    }
    if !lang
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
    {
        return Err(format!(
            "invalid Tesseract language `{lang}`: only ASCII letters, digits, `_`, `-`, and `+` are allowed"
        ));
    }
    Ok(())
}

/// Validate an HTTP(S) OCR endpoint URL (scheme, non-empty authority, no
/// whitespace or control characters).
pub fn validate_http_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .ok_or_else(|| format!("OCR endpoint must use http:// or https:// (got `{url}`)"))?;
    if trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err("OCR endpoint URL must not contain whitespace or control characters".into());
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() || host.starts_with(':') {
        return Err(format!("OCR endpoint URL is missing a host: `{url}`"));
    }
    Ok(())
}

/// A pluggable OCR engine. Implement this to wire an external recognizer;
/// [`ocr_scanned`] invokes it only for pages flagged as likely scanned.
pub trait OcrBackend {
    /// Recognize text for a page (1-based). `width`/`height` are PDF points.
    fn recognize_page(&self, page_number: usize, width: f64, height: f64)
    -> Result<String, String>;
}

/// A decoded 8-bit grayscale raster, ready to hand to an OCR engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrayImage {
    pub width: u32,
    pub height: u32,
    /// Row-major luminance, one byte per pixel (`width * height` bytes).
    pub pixels: Vec<u8>,
}

fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000) as u8
}

fn cmyk_to_luma(c: u8, m: u8, y: u8, k: u8) -> u8 {
    let (c, m, y, k) = (c as u32, m as u32, y as u32, k as u32);
    let r = ((255 - c) * (255 - k)) / 255;
    let g = ((255 - m) * (255 - k)) / 255;
    let b = ((255 - y) * (255 - k)) / 255;
    ((r * 299 + g * 587 + b * 114) / 1000) as u8
}

fn check_pixel_budget(w: u32, h: u32) -> Option<usize> {
    if w == 0 || h == 0 {
        return None;
    }
    let total = (w as u64).checked_mul(h as u64)?;
    if total > MAX_OCR_IMAGE_PIXELS {
        return None;
    }
    usize::try_from(total).ok()
}

/// Decode an [`engine::ImageBlob`] to 8-bit grayscale pixels using the crate's
/// built-in pure-Rust codecs.
///
/// Supports:
/// - `DCTDecode` (baseline, extended sequential, progressive, and Adobe CMYK JPEG)
/// - `JPXDecode` (JPEG 2000)
/// - `CCITTFaxDecode` (Group 3 1-D, Group 3 2-D, and Group 4, honoring `/BlackIs1`
///   and `/Decode [1 0]`)
/// - `JBIG2Decode` (with optional `/JBIG2Globals`)
/// - Raw / `FlateDecode` `Indexed` palettes, `DeviceGray` (1/2/4/8 bpc),
///   `DeviceCMYK` (8 bpc), and `DeviceRGB` (8 bpc)
pub fn decode_blob(blob: &engine::ImageBlob) -> Option<GrayImage> {
    let (w, h) = (blob.width, blob.height);
    let n = check_pixel_budget(w, h)?;

    // JPEG (DCTDecode) via the built-in pure-Rust decoder.
    if blob.filter.contains("DCTDecode") {
        let img = crate::image::jpeg::decode(&blob.bytes)?;
        let count = check_pixel_budget(img.width, img.height)?;
        if img.rgb.len() < count.checked_mul(3)? {
            return None;
        }
        let mut pixels = Vec::with_capacity(count);
        for px in img.rgb.as_chunks::<3>().0.iter().take(count) {
            pixels.push(rgb_to_luma(px[0], px[1], px[2]));
        }
        return Some(GrayImage {
            width: img.width,
            height: img.height,
            pixels,
        });
    }

    // JPEG 2000 (JPXDecode) via the built-in pure-Rust decoder.
    if blob.filter.contains("JPXDecode") {
        let img = crate::image::jpx::decode(&blob.bytes)?;
        let count = check_pixel_budget(img.width, img.height)?;
        let comps = img.components;
        if comps == 0 || img.data.len() < count.checked_mul(comps)? {
            return None;
        }
        let is_cmyk = matches!(blob.color_space.as_str(), "DeviceCMYK" | "CMYK");
        let mut pixels = Vec::with_capacity(count);
        for px in img.data.chunks_exact(comps).take(count) {
            let luma = match comps {
                1 => px[0],
                4 if is_cmyk => cmyk_to_luma(px[0], px[1], px[2], px[3]),
                c if c >= 3 => rgb_to_luma(px[0], px[1], px[2]),
                _ => px[0],
            };
            pixels.push(luma);
        }
        return Some(GrayImage {
            width: img.width,
            height: img.height,
            pixels,
        });
    }

    // CCITT Group 3 (1-D / 2-D) and Group 4 (T.6) fax scans.
    if blob.filter.contains("CCITTFaxDecode")
        && let Some(cc) = &blob.ccitt
    {
        let width = if cc.columns > 0 { cc.columns } else { w };
        let rows = if cc.rows > 0 { cc.rows } else { h };
        check_pixel_budget(width, rows)?;
        let packed = crate::image::ccitt::decode(
            &blob.bytes,
            &crate::image::ccitt::Params {
                k: cc.k,
                columns: width as usize,
                rows: rows as usize,
                byte_align: cc.byte_align,
            },
        )?;
        let stride = (width as usize).div_ceil(8);
        if stride == 0 {
            return None;
        }
        let actual_rows = (packed.len() / stride).min(rows as usize);
        if actual_rows == 0 {
            return None;
        }
        let mut pixels = unpack_gray(&packed, width as usize, actual_rows, 1)?;
        // `ccitt::decode` normalises white runs to 1 (255) and black runs to 0.
        // ISO 32000-1 Table 11: `/BlackIs1 true` flips the bit polarity, and
        // `/Decode [1 0]` flips it again — XOR handles all four combinations.
        if cc.black_is_1 ^ blob.invert_decode {
            for px in &mut pixels {
                *px = 255 - *px;
            }
        }
        return Some(GrayImage {
            width,
            height: actual_rows as u32,
            pixels,
        });
    }

    // JBIG2 bilevel scans (with optional `/JBIG2Globals`).
    if blob.filter.contains("JBIG2Decode") {
        let globals = blob.jbig2_globals.as_deref().unwrap_or(&[]);
        let bitmap =
            crate::image::jbig2::decode_embedded(globals, &blob.bytes, w as usize, h as usize)?;
        if bitmap.bits.len() < n {
            return None;
        }
        let mut pixels = Vec::with_capacity(n);
        for &bit in bitmap.bits.iter().take(n) {
            // JBIG2 represents black ink as 1 and white paper as 0.
            let dark = (bit != 0) ^ blob.invert_decode;
            pixels.push(if dark { 0 } else { 255 });
        }
        return Some(GrayImage {
            width: w,
            height: h,
            pixels,
        });
    }

    // Raw sample stream (Flate already undone by extract_image_blobs).
    let cs = blob.color_space.as_str();
    let gray = matches!(cs, "DeviceGray" | "CalGray" | "G");
    let cmyk = matches!(cs, "DeviceCMYK" | "CMYK");
    let bpc = blob.bits_per_component;

    // Indexed / palette: each sample is an index into a color lookup table.
    if cs == "Indexed"
        && let Some(pal) = &blob.palette
        && let Some(indices) = unpack_samples(&blob.bytes, w as usize, h as usize, bpc)
    {
        let bc = pal.base_components as usize;
        let mut pixels = Vec::with_capacity(indices.len());
        for &idx in &indices {
            let off = idx as usize * bc;
            pixels.push(palette_luma(&pal.data, off, bc));
        }
        return Some(GrayImage {
            width: w,
            height: h,
            pixels,
        });
    }

    if gray {
        // Rows are padded to a byte boundary; unpack 1/2/4/8-bit samples,
        // scaling sub-byte depths up to the full 0–255 range. This covers
        // bilevel scans (the common 1-bit fax-style page image).
        if let Some(mut pixels) = unpack_gray(&blob.bytes, w as usize, h as usize, bpc) {
            if blob.invert_decode {
                for px in &mut pixels {
                    *px = 255 - *px;
                }
            }
            return Some(GrayImage {
                width: w,
                height: h,
                pixels,
            });
        }
    }

    // 8-bit DeviceCMYK (4 samples/pixel).
    if cmyk && bpc == 8 && blob.bytes.len() >= n.checked_mul(4)? {
        let mut pixels = Vec::with_capacity(n);
        for px in blob.bytes.as_chunks::<4>().0.iter().take(n) {
            pixels.push(cmyk_to_luma(px[0], px[1], px[2], px[3]));
        }
        return Some(GrayImage {
            width: w,
            height: h,
            pixels,
        });
    }

    // Treat 8-bit, 3-samples/pixel as RGB and convert to luma.
    if bpc == 8 && blob.bytes.len() >= n.checked_mul(3)? {
        let mut pixels = Vec::with_capacity(n);
        for px in blob.bytes.as_chunks::<3>().0.iter().take(n) {
            pixels.push(rgb_to_luma(px[0], px[1], px[2]));
        }
        return Some(GrayImage {
            width: w,
            height: h,
            pixels,
        });
    }
    None
}

/// Encode an 8-bit grayscale image to in-memory PNG bytes in pure Rust
/// (no external image crate required).
pub fn encode_png(image: &GrayImage) -> Result<Vec<u8>, String> {
    let expected = check_pixel_budget(image.width, image.height)
        .ok_or_else(|| "invalid or oversized OCR image dimensions".to_string())?;
    if image.pixels.len() != expected {
        return Err(format!(
            "invalid image buffer: expected {expected} bytes for {}x{}, got {}",
            image.width,
            image.height,
            image.pixels.len()
        ));
    }

    let w = image.width as usize;
    let h = image.height as usize;
    let mut scanlines = Vec::with_capacity((w + 1) * h);
    for row in image.pixels.chunks_exact(w) {
        scanlines.push(0u8); // PNG filter type 0 (None)
        scanlines.extend_from_slice(row);
    }
    let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&scanlines, 6);

    let mut out = Vec::with_capacity(64 + compressed.len());
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&image.width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&image.height.to_be_bytes());
    ihdr[8] = 8; // bit depth: 8
    ihdr[9] = 0; // color type: 0 (grayscale)
    ihdr[10] = 0; // compression: deflate
    ihdr[11] = 0; // filter: adaptive
    ihdr[12] = 0; // interlace: none
    write_png_chunk(&mut out, *b"IHDR", &ihdr);
    write_png_chunk(&mut out, *b"IDAT", &compressed);
    write_png_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

fn write_png_chunk(out: &mut Vec<u8>, kind: [u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(&kind);
    out.extend_from_slice(payload);
    let crc = crate::container::zip::crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Unpack a row-padded sample stream (1/2/4/8 bpc) to raw integer values.
fn unpack_samples(bytes: &[u8], w: usize, h: usize, bpc: u8) -> Option<Vec<u32>> {
    let bits = bpc as usize;
    if !matches!(bits, 1 | 2 | 4 | 8) {
        return None;
    }
    let stride = (w * bits).div_ceil(8); // bytes per row, padded to a byte
    if bytes.len() < stride.checked_mul(h)? {
        return None;
    }
    let max = (1u32 << bits) - 1;
    let mut out = Vec::with_capacity(w * h);
    for row in 0..h {
        let base = row * stride;
        for col in 0..w {
            let bit_pos = col * bits;
            let byte = bytes[base + bit_pos / 8];
            let shift = 8 - bits - (bit_pos % 8);
            out.push((byte >> shift) as u32 & max);
        }
    }
    Some(out)
}

/// Unpack a row-padded grayscale sample stream (1/2/4/8 bpc) to 8-bit luma.
fn unpack_gray(bytes: &[u8], w: usize, h: usize, bpc: u8) -> Option<Vec<u8>> {
    let max = (1u32 << bpc as usize) - 1;
    let samples = unpack_samples(bytes, w, h, bpc)?;
    // Scale each sample to the full 0–255 range (1-bit: 0→0, 1→255).
    Some(samples.iter().map(|&v| ((v * 255) / max) as u8).collect())
}

/// Luminance of a palette entry at byte offset `off` with `bc` components.
fn palette_luma(data: &[u8], off: usize, bc: usize) -> u8 {
    let get = |i: usize| data.get(off + i).copied().unwrap_or(0);
    match bc {
        1 => get(0),
        4 => cmyk_to_luma(get(0), get(1), get(2), get(3)),
        _ => rgb_to_luma(get(0), get(1), get(2)),
    }
}

/// An OCR engine that recognizes decoded raster images. Implement this and call
/// [`ocr_scanned_images`] or [`ocr_image_pages`] to OCR scanned pages.
pub trait ImageOcrBackend {
    fn recognize_image(&self, image: &GrayImage) -> Result<String, String>;
}

/// Decode each selected page's dominant image and run an [`ImageOcrBackend`]
/// over it. Propagates backend recognition errors instead of dropping them.
pub fn ocr_image_pages<B: ImageOcrBackend>(
    data: &[u8],
    doc: &PdfDocument,
    backend: &B,
    opts: &OcrOptions,
) -> Result<Vec<OcrResult>, PdfError> {
    let scanned = detect_scanned(data, doc)?;
    let blobs = engine::extract_image_blobs(data).unwrap_or_default();
    let mut out = Vec::new();
    for p in scanned.iter().filter(|p| opts.selects_page(p)) {
        let dominant = blobs
            .iter()
            .filter(|b| b.page_number == p.page_number)
            .max_by_key(|b| b.width as u64 * b.height as u64);
        let Some(blob) = dominant else {
            continue;
        };
        let Some(img) = decode_blob(blob) else {
            return Err(PdfError::ExportError(format!(
                "OCR could not decode image on page {} ({}x{}, {}, {})",
                p.page_number, blob.width, blob.height, blob.color_space, blob.filter
            )));
        };
        let text = backend.recognize_image(&img).map_err(|e| {
            PdfError::ExportError(format!("OCR failed on page {}: {e}", p.page_number))
        })?;
        out.push(OcrResult {
            page_number: p.page_number,
            text,
        });
    }
    Ok(out)
}

/// Decode each likely-scanned page's dominant image and run an
/// [`ImageOcrBackend`] over it.
pub fn ocr_scanned_images<B: ImageOcrBackend>(
    data: &[u8],
    doc: &PdfDocument,
    backend: &B,
) -> Result<Vec<OcrResult>, PdfError> {
    ocr_image_pages(data, doc, backend, &OcrOptions::default())
}

const COVERAGE_THRESHOLD: f64 = 0.5;
const TEXT_THRESHOLD: usize = 100;

/// Detect likely-scanned pages from image coverage vs. extractable text.
pub fn detect_scanned(data: &[u8], doc: &PdfDocument) -> Result<Vec<ScannedPage>, PdfError> {
    // If image placement can't be recovered, assume no images (coverage 0)
    // rather than failing the whole assessment.
    let placed = engine::extract_placed_images(data).unwrap_or_default();
    let mut out = Vec::with_capacity(doc.pages.len());
    for page in &doc.pages {
        let page_no = page.index + 1;
        let area = (page.width * page.height).max(1.0);
        let img_area: f64 = placed
            .iter()
            .filter(|p| p.page_number == page_no)
            .map(|p| {
                let w = (p.bbox[2] - p.bbox[0]).abs().min(page.width);
                let h = (p.bbox[3] - p.bbox[1]).abs().min(page.height);
                w * h
            })
            .sum();
        let coverage = (img_area / area).min(1.0);
        let text_chars: usize = page
            .text_content
            .iter()
            .map(|t| t.text.chars().filter(|c| !c.is_whitespace()).count())
            .sum();
        let likely_scanned = coverage >= COVERAGE_THRESHOLD && text_chars < TEXT_THRESHOLD;
        out.push(ScannedPage {
            page_number: page_no,
            image_coverage: (coverage * 1000.0).round() / 1000.0,
            text_chars,
            likely_scanned,
        });
    }
    Ok(out)
}

/// Run a caller-supplied [`OcrBackend`] over pages selected by `opts`.
/// Propagates backend errors instead of silently discarding them.
pub fn ocr_pages<B: OcrBackend>(
    data: &[u8],
    doc: &PdfDocument,
    backend: &B,
    opts: &OcrOptions,
) -> Result<Vec<OcrResult>, PdfError> {
    let pages = detect_scanned(data, doc)?;
    let mut out = Vec::new();
    for p in pages.iter().filter(|p| opts.selects_page(p)) {
        if let Some(page) = doc.pages.get(p.page_number - 1) {
            let text = backend
                .recognize_page(p.page_number, page.width, page.height)
                .map_err(|e| {
                    PdfError::ExportError(format!("OCR failed on page {}: {e}", p.page_number))
                })?;
            out.push(OcrResult {
                page_number: p.page_number,
                text,
            });
        }
    }
    Ok(out)
}

/// Run a caller-supplied OCR backend over every likely-scanned page.
pub fn ocr_scanned<B: OcrBackend>(
    data: &[u8],
    doc: &PdfDocument,
    backend: &B,
) -> Result<Vec<OcrResult>, PdfError> {
    ocr_pages(data, doc, backend, &OcrOptions::default())
}

/// Merge recognized OCR text back into a [`PdfDocument`]'s pages as synthetic
/// reading-order [`TextBlock`]s so downstream extraction, Markdown, structured
/// layout, and RAG chunking work seamlessly on scanned PDFs.
///
/// Returns the number of pages that received non-empty OCR text.
pub fn apply_ocr_results(doc: &mut PdfDocument, results: &[OcrResult]) -> usize {
    let mut applied = 0;
    for result in results {
        let Some(page_idx) = result.page_number.checked_sub(1) else {
            continue;
        };
        let Some(page) = doc.pages.get_mut(page_idx) else {
            continue;
        };
        let lines: Vec<&str> = result
            .text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let margin = 72.0_f64.min(page.width * 0.1).min(page.height * 0.1);
        let usable_h = (page.height - 2.0 * margin).max(14.0);
        let line_step = (usable_h / lines.len() as f64).clamp(10.0, 16.0);
        let max_w = (page.width - 2.0 * margin).max(72.0);
        for (i, line) in lines.iter().enumerate() {
            let y = (page.height - margin - (i as f64) * line_step).max(margin);
            let width = ((line.chars().count() as f64) * 5.5).min(max_w);
            page.text_content.push(TextBlock {
                reference: false,
                text: (*line).to_string(),
                x: margin,
                y,
                width,
                height: 11.0,
                font_size: 11.0,
                font_name: "OCR".to_string(),
                page_number: result.page_number,
            });
        }
        applied += 1;
    }
    applied
}

/// Format OCR results cleanly as Markdown, preserving headings/tables emitted
/// by VLM or layout-aware backends.
pub fn results_to_markdown(results: &[OcrResult]) -> String {
    match results {
        [] => String::new(),
        [only] => only.text.trim().to_string(),
        many => many
            .iter()
            .map(|r| format!("<!-- page {} -->\n\n{}", r.page_number, r.text.trim()))
            .collect::<Vec<_>>()
            .join("\n\n---\n\n"),
    }
}

/// RAII cleanup guard for temporary PNG files written for external CLI tools.
#[cfg(feature = "ocr")]
struct TempFile(std::path::PathBuf);

#[cfg(feature = "ocr")]
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A reference [`ImageOcrBackend`] that shells out to the Tesseract CLI
/// (`tesseract` on `PATH`). No FFI and no model downloads — just the widely
/// available `tesseract` binary. Only available with the `ocr` feature.
#[cfg(feature = "ocr")]
pub struct TesseractCli {
    /// Language(s) passed to `-l` (e.g. "eng", "eng+deu"). Defaults to "eng".
    pub lang: String,
}

#[cfg(feature = "ocr")]
impl Default for TesseractCli {
    fn default() -> Self {
        Self {
            lang: "eng".to_string(),
        }
    }
}

#[cfg(feature = "ocr")]
impl ImageOcrBackend for TesseractCli {
    fn recognize_image(&self, image: &GrayImage) -> Result<String, String> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);

        validate_tesseract_lang(&self.lang)?;
        let png = encode_png(image)?;
        let uniq = format!(
            "irondoc_ocr_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let png_path = std::env::temp_dir().join(format!("{uniq}.png"));
        std::fs::write(&png_path, &png).map_err(|e| format!("write temp png: {e}"))?;
        let _guard = TempFile(png_path.clone());

        let result = std::process::Command::new("tesseract")
            .arg(&png_path)
            .arg("stdout")
            .arg("-l")
            .arg(&self.lang)
            .output();

        match result {
            Ok(out) if out.status.success() => {
                Ok(String::from_utf8_lossy(&out.stdout).into_owned())
            }
            Ok(out) => Err(format!(
                "tesseract failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )),
            Err(e) => Err(format!("could not run `tesseract` (is it installed?): {e}")),
        }
    }
}

/// Convenience: OCR every likely-scanned page with the bundled Tesseract CLI
/// backend. Only available with the `ocr` feature.
#[cfg(feature = "ocr")]
pub fn recognize_scanned(
    data: &[u8],
    doc: &PdfDocument,
    lang: &str,
) -> Result<Vec<OcrResult>, PdfError> {
    recognize_scanned_with_options(data, doc, lang, &OcrOptions::default())
}

/// OCR pages selected by `opts` using the Tesseract CLI backend.
#[cfg(feature = "ocr")]
pub fn recognize_scanned_with_options(
    data: &[u8],
    doc: &PdfDocument,
    lang: &str,
    opts: &OcrOptions,
) -> Result<Vec<OcrResult>, PdfError> {
    validate_tesseract_lang(lang).map_err(PdfError::ExportError)?;
    let backend = TesseractCli {
        lang: lang.to_string(),
    };
    ocr_image_pages(data, doc, &backend, opts)
}

/// A recognized word/line with position and confidence (from an HTTP backend).
#[cfg(feature = "ocr")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrWord {
    pub text: String,
    /// Bounding box [x1, y1, x2, y2] in the image's pixel space.
    pub bbox: [f64; 4],
    pub confidence: f64,
}

/// An [`ImageOcrBackend`] that delegates to an external OCR HTTP server —
/// e.g. **PaddleOCR**, EasyOCR, or any liteparse-compatible `/ocr` endpoint.
/// The server receives the page image (PNG) in the request body and returns
/// `{ "results": [ { "text", "bbox": [x1,y1,x2,y2], "confidence" } ] }`.
/// Only available with the `ocr` feature.
#[cfg(feature = "ocr")]
pub struct HttpOcrBackend {
    /// Full URL of the `/ocr` endpoint (e.g. "http://localhost:8868/ocr").
    pub endpoint: String,
    /// Request timeout in seconds.
    pub timeout_secs: u64,
}

#[cfg(feature = "ocr")]
impl HttpOcrBackend {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            timeout_secs: 60,
        }
    }
}

/// Parse a liteparse/PaddleOCR-style `/ocr` JSON response into words.
#[cfg(feature = "ocr")]
pub fn parse_ocr_response(json: &str) -> Result<Vec<OcrWord>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    // Accept either {"results":[...]} or a bare array of results.
    let arr = v
        .get("results")
        .and_then(|r| r.as_array())
        .or_else(|| v.as_array())
        .ok_or_else(|| "response missing `results` array".to_string())?;
    let mut out = Vec::new();
    for r in arr {
        let text = r
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string();
        if text.trim().is_empty() {
            continue;
        }
        let mut bbox = [0.0; 4];
        if let Some(b) = r.get("bbox").and_then(|b| b.as_array()) {
            for (i, slot) in bbox.iter_mut().enumerate() {
                *slot = b.get(i).and_then(|x| x.as_f64()).unwrap_or(0.0);
            }
        }
        let confidence = r.get("confidence").and_then(|c| c.as_f64()).unwrap_or(1.0);
        out.push(OcrWord {
            text,
            bbox,
            confidence,
        });
    }
    Ok(out)
}

#[cfg(feature = "ocr")]
impl ImageOcrBackend for HttpOcrBackend {
    fn recognize_image(&self, image: &GrayImage) -> Result<String, String> {
        validate_http_url(&self.endpoint)?;
        let png = encode_png(image)?;
        let resp = ureq::post(&self.endpoint)
            .timeout(std::time::Duration::from_secs(self.timeout_secs))
            .set("Content-Type", "image/png")
            .send_bytes(&png)
            .map_err(|e| format!("OCR request to {} failed: {e}", self.endpoint))?;
        let body = resp.into_string().map_err(|e| e.to_string())?;
        let mut words = parse_ocr_response(&body)?;
        // Join recognized words/lines top-to-bottom, left-to-right.
        words.sort_by(|a, b| {
            a.bbox[1]
                .partial_cmp(&b.bbox[1])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    a.bbox[0]
                        .partial_cmp(&b.bbox[0])
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });
        Ok(words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

/// Convenience: OCR every likely-scanned page via an external HTTP OCR server
/// (PaddleOCR / EasyOCR / liteparse-compatible). Only with the `ocr` feature.
#[cfg(feature = "ocr")]
pub fn recognize_scanned_http(
    data: &[u8],
    doc: &PdfDocument,
    endpoint: &str,
) -> Result<Vec<OcrResult>, PdfError> {
    recognize_scanned_http_with_options(data, doc, endpoint, &OcrOptions::default())
}

/// OCR pages selected by `opts` via an external HTTP `/ocr` server.
#[cfg(feature = "ocr")]
pub fn recognize_scanned_http_with_options(
    data: &[u8],
    doc: &PdfDocument,
    endpoint: &str,
    opts: &OcrOptions,
) -> Result<Vec<OcrResult>, PdfError> {
    validate_http_url(endpoint).map_err(PdfError::ExportError)?;
    let backend = HttpOcrBackend::new(endpoint);
    ocr_image_pages(data, doc, &backend, opts)
}

/// Standard-alphabet base64 (for embedding images in JSON data URLs).
#[cfg(feature = "ocr")]
fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[(n >> 18 & 63) as usize] as char);
        out.push(T[(n >> 12 & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6 & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// An [`ImageOcrBackend`] that calls a document-parsing **vision-language model**
/// over an OpenAI-compatible `/v1/chat/completions` endpoint — e.g.
/// **PaddleOCR-VL-1.6** served with vLLM (`vllm serve PaddlePaddle/PaddleOCR-VL-1.6`),
/// or any OpenAI-compatible VLM. The page image is sent as a base64 data URL with
/// a text prompt; the model's Markdown reply (`choices[0].message.content`) is
/// returned. Only available with the `ocr` feature.
#[cfg(feature = "ocr")]
pub struct VlmOcrBackend {
    /// Chat-completions URL (e.g. "http://localhost:8080/v1/chat/completions").
    pub endpoint: String,
    /// Model name the server expects.
    pub model: String,
    /// Instruction prompt sent alongside the image.
    pub prompt: String,
    /// Optional bearer token for the `Authorization` header.
    pub api_key: Option<String>,
    pub timeout_secs: u64,
}

#[cfg(feature = "ocr")]
impl VlmOcrBackend {
    pub fn new(endpoint: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            model: model.into(),
            prompt: "Convert this document image to Markdown, preserving \
                     reading order, tables, and formulas."
                .to_string(),
            api_key: None,
            timeout_secs: 120,
        }
    }

    pub fn with_api_key(mut self, api_key: Option<String>) -> Self {
        self.api_key = api_key;
        self
    }
}

/// Extract the assistant message text from an OpenAI chat-completions response.
#[cfg(feature = "ocr")]
pub fn parse_vlm_response(json: &str) -> Result<String, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if let Some(err) = v.get("error") {
        return Err(format!("VLM server error: {err}"));
    }
    let content = v
        .pointer("/choices/0/message/content")
        .ok_or_else(|| "response missing choices[0].message.content".to_string())?;
    match content {
        serde_json::Value::String(s) => Ok(s.clone()),
        // Some servers return content as an array of typed parts.
        serde_json::Value::Array(parts) => Ok(parts
            .iter()
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("")),
        _ => Err("unexpected content type".to_string()),
    }
}

#[cfg(feature = "ocr")]
impl ImageOcrBackend for VlmOcrBackend {
    fn recognize_image(&self, image: &GrayImage) -> Result<String, String> {
        validate_http_url(&self.endpoint)?;
        let png = encode_png(image)?;
        let data_url = format!("data:image/png;base64,{}", b64_encode(&png));
        let body = serde_json::json!({
            "model": self.model,
            "temperature": 0,
            "max_tokens": 4096,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": self.prompt },
                    { "type": "image_url", "image_url": { "url": data_url } }
                ]
            }]
        });
        let mut req = ureq::post(&self.endpoint)
            .timeout(std::time::Duration::from_secs(self.timeout_secs))
            .set("Content-Type", "application/json");
        if let Some(key) = &self.api_key {
            req = req.set("Authorization", &format!("Bearer {key}"));
        }
        let resp = req
            .send_string(&body.to_string())
            .map_err(|e| format!("VLM request to {} failed: {e}", self.endpoint))?;
        let text = resp.into_string().map_err(|e| e.to_string())?;
        parse_vlm_response(&text)
    }
}

/// Convenience: parse every likely-scanned page with a document-parsing VLM
/// (e.g. PaddleOCR-VL-1.6) over an OpenAI-compatible endpoint. `ocr` feature.
#[cfg(feature = "ocr")]
pub fn recognize_scanned_vlm(
    data: &[u8],
    doc: &PdfDocument,
    endpoint: &str,
    model: &str,
) -> Result<Vec<OcrResult>, PdfError> {
    recognize_scanned_vlm_with_options(data, doc, endpoint, model, None, &OcrOptions::default())
}

/// Parse pages selected by `opts` using an OpenAI-compatible VLM endpoint.
#[cfg(feature = "ocr")]
pub fn recognize_scanned_vlm_with_options(
    data: &[u8],
    doc: &PdfDocument,
    endpoint: &str,
    model: &str,
    api_key: Option<String>,
    opts: &OcrOptions,
) -> Result<Vec<OcrResult>, PdfError> {
    validate_http_url(endpoint).map_err(PdfError::ExportError)?;
    let backend = VlmOcrBackend::new(endpoint, model).with_api_key(api_key);
    ocr_image_pages(data, doc, &backend, opts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PdfMetadata, PdfPage, TextBlock};

    fn doc_with(pages: Vec<PdfPage>) -> PdfDocument {
        PdfDocument::from_parts("1.7".into(), pages, PdfMetadata::default(), vec![], vec![])
    }

    fn raw_blob(
        width: u32,
        height: u32,
        bpc: u8,
        cs: &str,
        filter: &str,
        bytes: Vec<u8>,
    ) -> engine::ImageBlob {
        engine::ImageBlob {
            page_number: 1,
            width,
            height,
            bits_per_component: bpc,
            color_space: cs.into(),
            filter: filter.into(),
            bytes,
            palette: None,
            ccitt: None,
            invert_decode: false,
            jbig2_globals: None,
        }
    }

    #[test]
    fn text_page_not_scanned() {
        let page = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: (0..50)
                .map(|i| TextBlock {
                    reference: false,
                    text: "lots of words here ".into(),
                    x: 72.0,
                    y: 700.0 - i as f64,
                    width: 100.0,
                    height: 10.0,
                    font_size: 10.0,
                    font_name: "F".into(),
                    page_number: 1,
                })
                .collect(),
        };
        let doc = doc_with(vec![page]);
        let report = detect_scanned(b"%PDF-1.4", &doc).unwrap();
        assert_eq!(report.len(), 1);
        assert!(!report[0].likely_scanned);
        assert!(report[0].text_chars > TEXT_THRESHOLD);
    }

    struct StubOcr;
    impl OcrBackend for StubOcr {
        fn recognize_page(&self, n: usize, _w: f64, _h: f64) -> Result<String, String> {
            Ok(format!("ocr text page {n}"))
        }
    }

    #[test]
    fn decodes_raw_gray_blob() {
        let blob = raw_blob(2, 2, 8, "DeviceGray", "FlateDecode", vec![10, 20, 30, 40]);
        let img = decode_blob(&blob).expect("decoded");
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(img.pixels, vec![10, 20, 30, 40]);
    }

    #[test]
    fn decodes_inverted_gray_blob() {
        let mut blob = raw_blob(2, 1, 8, "DeviceGray", "FlateDecode", vec![10, 240]);
        blob.invert_decode = true;
        let img = decode_blob(&blob).expect("decoded");
        assert_eq!(img.pixels, vec![245, 15]);
    }

    #[test]
    fn unpacks_1bit_bilevel() {
        let px = unpack_gray(&[0b1010_1010], 8, 1, 1).unwrap();
        assert_eq!(px, vec![255, 0, 255, 0, 255, 0, 255, 0]);
    }

    #[test]
    fn unpacks_4bit_gray_with_row_padding() {
        let px = unpack_gray(&[0x0F, 0x80], 3, 1, 4).unwrap();
        assert_eq!(px, vec![0, 255, 136]);
    }

    #[test]
    fn decodes_1bit_blob_via_decode_blob() {
        let blob = raw_blob(8, 1, 1, "DeviceGray", "FlateDecode", vec![0b1111_0000]);
        let img = decode_blob(&blob).expect("decoded");
        assert_eq!(img.pixels, vec![255, 255, 255, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn decodes_rgb_blob_to_luma() {
        let blob = raw_blob(1, 1, 8, "DeviceRGB", "FlateDecode", vec![255, 0, 0]);
        let img = decode_blob(&blob).expect("decoded");
        assert_eq!(img.pixels.len(), 1);
        assert!((img.pixels[0] as i32 - 76).abs() <= 1);
    }

    #[test]
    fn decodes_cmyk_blob_to_luma() {
        // Pure cyan (255,0,0,0) -> RGB(0,255,255) -> luma (587*255+114*255)/1000 = 178
        // Full black (0,0,0,255) -> RGB(0,0,0) -> luma 0
        // Pure white (0,0,0,0) -> RGB(255,255,255) -> luma 255
        let blob = raw_blob(
            3,
            1,
            8,
            "DeviceCMYK",
            "FlateDecode",
            vec![255, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0],
        );
        let img = decode_blob(&blob).expect("decoded");
        assert!((img.pixels[0] as i32 - 178).abs() <= 1);
        assert_eq!(img.pixels[1], 0);
        assert_eq!(img.pixels[2], 255);
    }

    #[test]
    fn decodes_indexed_palette() {
        let mut blob = raw_blob(4, 1, 1, "Indexed", "FlateDecode", vec![0b1010_0000]);
        blob.palette = Some(engine::Palette {
            base_components: 3,
            data: vec![0, 0, 0, 255, 255, 255],
        });
        let img = decode_blob(&blob).expect("decoded");
        assert_eq!(img.pixels, vec![255, 0, 255, 0]);
    }

    #[test]
    fn decodes_ccitt_group3_and_polarity_xor() {
        // White 4 ("1011"), Black 2 ("11"), White 2 ("0111") -> bits 10111101 11000000
        let g3_bytes = vec![0b1011_1101, 0b1100_0000];
        let mut blob = raw_blob(8, 1, 1, "DeviceGray", "CCITTFaxDecode", g3_bytes);
        blob.ccitt = Some(engine::CcittParams {
            k: 0,
            columns: 8,
            rows: 1,
            black_is_1: false,
            byte_align: false,
        });
        let img = decode_blob(&blob).expect("G3 decode");
        assert_eq!(img.pixels, vec![255, 255, 255, 255, 0, 0, 255, 255]);

        // BlackIs1 true alone inverts polarity.
        blob.ccitt.as_mut().unwrap().black_is_1 = true;
        let inverted = decode_blob(&blob).expect("G3 black_is_1");
        assert_eq!(inverted.pixels, vec![0, 0, 0, 0, 255, 255, 0, 0]);

        // BlackIs1 true + Decode [1 0] cancels out back to normal polarity.
        blob.invert_decode = true;
        let cancelled = decode_blob(&blob).expect("G3 black_is_1 + invert_decode");
        assert_eq!(cancelled.pixels, vec![255, 255, 255, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn decodes_ccitt_group4() {
        // Group 4 coding of an 8x2 image against an all-white reference row:
        // Row 0: White 2, Black 2, White 4 -> H(001) + W2(0111) + B2(11) + V(0)(1)
        // Row 1: identical to Row 0 -> V(0)(1), V(0)(1), V(0)(1)
        // Bitstream: 001 0111 11 1 1 1 1 = 00101111 11111000
        let g4_bytes = vec![0b0010_1111, 0b1111_1000];
        let mut blob = raw_blob(8, 2, 1, "DeviceGray", "CCITTFaxDecode", g4_bytes);
        blob.ccitt = Some(engine::CcittParams {
            k: -1,
            columns: 8,
            rows: 2,
            black_is_1: false,
            byte_align: false,
        });
        let img = decode_blob(&blob).expect("G4 decode");
        assert_eq!((img.width, img.height), (8, 2));
        let row = [255, 255, 0, 0, 255, 255, 255, 255];
        assert_eq!(&img.pixels[..8], &row);
        assert_eq!(&img.pixels[8..16], &row);
    }

    #[test]
    fn rejects_oversized_pixel_bomb() {
        let blob = raw_blob(50_000, 50_000, 8, "DeviceGray", "FlateDecode", vec![]);
        assert!(decode_blob(&blob).is_none());
    }

    #[test]
    fn pure_rust_png_encoder_emits_valid_grayscale_png() {
        let img = GrayImage {
            width: 3,
            height: 2,
            pixels: vec![0, 128, 255, 64, 192, 32],
        };
        let png = encode_png(&img).expect("png");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 3);
        assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 2);
        assert_eq!(png[24], 8); // 8-bit
        assert_eq!(png[25], 0); // grayscale
        // Verify IHDR CRC32 matches.
        let ihdr_crc = u32::from_be_bytes([png[29], png[30], png[31], png[32]]);
        assert_eq!(ihdr_crc, crate::container::zip::crc32(&png[12..29]));
        // Verify trailing IEND chunk.
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
        // Verify IDAT zlib decompresses back to exact filter-0 scanlines.
        let idat_len = u32::from_be_bytes([png[33], png[34], png[35], png[36]]) as usize;
        assert_eq!(&png[37..41], b"IDAT");
        let inflated = miniz_oxide::inflate::decompress_to_vec_zlib(&png[41..41 + idat_len])
            .expect("valid zlib");
        assert_eq!(inflated, vec![0, 0, 128, 255, 0, 64, 192, 32]);
    }

    #[test]
    fn validates_tesseract_lang_and_http_urls() {
        assert!(validate_tesseract_lang("eng").is_ok());
        assert!(validate_tesseract_lang("eng+deu").is_ok());
        assert!(validate_tesseract_lang("chi_sim+eng").is_ok());
        assert!(validate_tesseract_lang("").is_err());
        assert!(validate_tesseract_lang("-l").is_err());
        assert!(validate_tesseract_lang("../etc/passwd").is_err());
        assert!(validate_tesseract_lang("eng;rm -rf /").is_err());

        assert!(validate_http_url("http://127.0.0.1:8868/ocr").is_ok());
        assert!(validate_http_url("https://ocr.example.com/v1/chat/completions").is_ok());
        assert!(validate_http_url("file:///etc/passwd").is_err());
        assert!(validate_http_url("http://").is_err());
        assert!(validate_http_url("http://localhost:8080/ocr\r\nX-Inject: 1").is_err());
    }

    #[test]
    fn parses_page_lists() {
        assert_eq!(parse_page_list("3", 10).unwrap(), vec![3]);
        assert_eq!(
            parse_page_list("1-3,5,2-4", 10).unwrap(),
            vec![1, 2, 3, 4, 5]
        );
        assert_eq!(parse_page_list("8-20", 10).unwrap(), vec![8, 9, 10]);
        assert!(parse_page_list("", 10).is_err());
        assert!(parse_page_list("0", 10).is_err());
        assert!(parse_page_list("5-2", 10).is_err());
        assert!(parse_page_list("abc", 10).is_err());
    }

    #[test]
    fn applies_ocr_results_into_pdf_document() {
        let mut doc = doc_with(vec![PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![],
        }]);
        let applied = apply_ocr_results(
            &mut doc,
            &[OcrResult {
                page_number: 1,
                text: "Quarterly Report\n\nRevenue reached $12M.\n".into(),
            }],
        );
        assert_eq!(applied, 1);
        assert_eq!(doc.pages[0].text_content.len(), 2);
        assert!(doc.pages[0].text_content[0].y > doc.pages[0].text_content[1].y);
        let md = doc.to_markdown();
        assert!(md.contains("Quarterly Report"));
        assert!(md.contains("Revenue reached $12M."));
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn parses_http_ocr_response() {
        let json = r#"{"results":[
            {"text":"Hello","bbox":[10,20,60,40],"confidence":0.98},
            {"text":"world","bbox":[70,20,120,40],"confidence":0.95},
            {"text":"  ","bbox":[0,0,1,1],"confidence":0.1}
        ]}"#;
        let words = parse_ocr_response(json).unwrap();
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Hello");
        assert_eq!(words[0].bbox, [10.0, 20.0, 60.0, 40.0]);
        assert!((words[1].confidence - 0.95).abs() < 1e-9);
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn parses_bare_array_ocr_response() {
        let json = r#"[{"text":"X","bbox":[1,2,3,4],"confidence":1.0}]"#;
        assert_eq!(parse_ocr_response(json).unwrap().len(), 1);
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn base64_known_vectors() {
        assert_eq!(b64_encode(b"Man"), "TWFu");
        assert_eq!(b64_encode(b"Ma"), "TWE=");
        assert_eq!(b64_encode(b"M"), "TQ==");
        assert_eq!(b64_encode(b""), "");
    }

    #[cfg(feature = "ocr")]
    #[test]
    fn parses_vlm_chat_response() {
        let s = r##"{"choices":[{"message":{"role":"assistant","content":"# Title\n\nBody"}}]}"##;
        assert_eq!(parse_vlm_response(s).unwrap(), "# Title\n\nBody");
        let a = r#"{"choices":[{"message":{"content":[{"type":"text","text":"Hello "},{"type":"text","text":"world"}]}}]}"#;
        assert_eq!(parse_vlm_response(a).unwrap(), "Hello world");
        assert!(parse_vlm_response(r#"{"error":{"message":"bad"}}"#).is_err());
    }

    #[test]
    fn ocr_backend_invoked_for_scanned() {
        let page = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![],
        };
        let doc = doc_with(vec![page]);
        // No images => not flagged; backend should not run. Confirms gating.
        let results = ocr_scanned(b"%PDF-1.4", &doc, &StubOcr).unwrap();
        assert!(results.is_empty());

        // With `force: true`, the page IS passed to the backend.
        let forced = ocr_pages(
            b"%PDF-1.4",
            &doc,
            &StubOcr,
            &OcrOptions::default().forced(true),
        )
        .unwrap();
        assert_eq!(forced.len(), 1);
        assert_eq!(forced[0].text, "ocr text page 1");
    }
}
