// SPDX-License-Identifier: AGPL-3.0-or-later
//! Pure-Rust PDF 1.7 writer over the shared [`crate::typeset::Typeset`] display list.
//!
//! Emits searchable, selectable text using the Standard-14 BaseFont families
//! (matching the exact metrics [`crate::typeset`] used to break lines), vector
//! fills/strokes/clips, embedded JPEG (`/DCTDecode`) and PNG (`/FlateDecode` +
//! `/SMask`) image XObjects, clickable URI link annotations, and `/Info`
//! metadata. Tagged PDF / PDF/UA structure trees are explicitly not emitted
//! and are surfaced in [`crate::writer::preview_export`].

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::PdfError;
use crate::doc::{Asset, SemanticDoc};
use crate::engine::RenderOp;
use crate::typeset::{self, Typeset};

const STANDARD_FONTS: [(&str, &str); 12] = [
    ("F1", "Helvetica"),
    ("F2", "Helvetica-Bold"),
    ("F3", "Helvetica-Oblique"),
    ("F4", "Helvetica-BoldOblique"),
    ("F5", "Times-Roman"),
    ("F6", "Times-Bold"),
    ("F7", "Times-Italic"),
    ("F8", "Times-BoldItalic"),
    ("F9", "Courier"),
    ("F10", "Courier-Bold"),
    ("F11", "Courier-Oblique"),
    ("F12", "Courier-BoldOblique"),
];

/// Optional document metadata written into the PDF `/Info` dictionary.
#[derive(Debug, Clone, Default)]
pub struct PdfDocInfo {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub creator: Option<String>,
}

/// Render a [`SemanticDoc`] through the shared typesetter into a PDF 1.7 byte stream.
pub fn pdf(semantic: &SemanticDoc) -> Result<Vec<u8>, PdfError> {
    let ts = typeset::typeset(semantic);
    let info = PdfDocInfo {
        title: semantic.title.clone(),
        author: semantic.author.clone(),
        subject: semantic.subject.clone(),
        creator: semantic.creator.clone(),
    };
    pdf_from_typeset(&ts, &info, &semantic.assets)
}

/// Emit a PDF 1.7 byte stream directly from an already-computed [`Typeset`].
pub fn pdf_from_typeset(
    ts: &Typeset,
    info: &PdfDocInfo,
    assets: &[Asset],
) -> Result<Vec<u8>, PdfError> {
    let mut builder = PdfBuilder::new();

    // Reserve catalog (1) and pages tree (2).
    let catalog_id = builder.reserve();
    let pages_id = builder.reserve();

    // Emit the 12 Standard-14 font dictionaries once and share across all pages.
    let mut font_refs = Vec::with_capacity(STANDARD_FONTS.len());
    for &(key, base_font) in &STANDARD_FONTS {
        let obj_id = builder.add_object(
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{base_font} /Encoding /WinAnsiEncoding >>"
            )
            .into_bytes(),
        );
        font_refs.push((key, obj_id));
    }

    // Embed supported raster assets (JPEG / PNG) as shared PDF Image XObjects.
    let mut xobj_by_name: HashMap<String, (String, u32)> = HashMap::new();
    for (idx, asset) in assets.iter().enumerate() {
        if let Some(obj_id) = embed_asset(&mut builder, asset) {
            let res_name = format!("Im{}", idx + 1);
            xobj_by_name.insert(asset.id.clone(), (res_name, obj_id));
        }
    }

    let font_res_str = {
        let mut s = String::from("<< ");
        for &(key, id) in &font_refs {
            let _ = write!(&mut s, "/{key} {id} 0 R ");
        }
        s.push_str(">>");
        s
    };

    let mut page_ids = Vec::new();
    let page_count = ts.display.len();

    if page_count == 0 {
        let content_id = builder.add_stream(b"", false);
        let page_id = builder.add_object(
            format!(
                "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 612 792] \
                 /Resources << /Font {font_res_str} >> /Contents {content_id} 0 R >>"
            )
            .into_bytes(),
        );
        page_ids.push(page_id);
    } else {
        for (page_idx, dl) in ts.display.iter().enumerate() {
            let page_num = page_idx + 1;
            let width = if dl.width.is_finite() && dl.width > 0.0 {
                dl.width
            } else {
                612.0
            };
            let height = if dl.height.is_finite() && dl.height > 0.0 {
                dl.height
            } else {
                792.0
            };

            let mut used_xobjs: Vec<(String, u32)> = Vec::new();
            let mut stream = String::with_capacity(4096);
            emit_display_ops(&dl.ops, &xobj_by_name, &mut used_xobjs, &mut stream);

            let content_id = builder.add_stream(stream.as_bytes(), true);

            // Clickable URI link annotations for this page.
            let mut annot_ids = Vec::new();
            for ann in &ts.annotations {
                if ann.page_number != page_num {
                    continue;
                }
                if let Some(uri) = &ann.uri {
                    let [x0, y0, x1, y1] = ann.rect;
                    let uri_lit = pdf_literal_bytes(uri.as_bytes());
                    let annot_id = builder.add_object(
                        format!(
                            "<< /Type /Annot /Subtype /Link /Rect [{:.2} {:.2} {:.2} {:.2}] \
                             /Border [0 0 0] /A << /S /URI /URI {} >> >>",
                            x0, y0, x1, y1, uri_lit
                        )
                        .into_bytes(),
                    );
                    annot_ids.push(annot_id);
                }
            }

            let xobj_entry = if used_xobjs.is_empty() {
                String::new()
            } else {
                let mut s = String::from(" /XObject << ");
                for (name, id) in &used_xobjs {
                    let _ = write!(&mut s, "/{name} {id} 0 R ");
                }
                s.push_str(">>");
                s
            };
            let annots_entry = if annot_ids.is_empty() {
                String::new()
            } else {
                let mut s = String::from(" /Annots [ ");
                for id in &annot_ids {
                    let _ = write!(&mut s, "{id} 0 R ");
                }
                s.push(']');
                s
            };

            let page_id = builder.add_object(
                format!(
                    "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 {:.2} {:.2}] \
                     /Resources << /Font {font_res_str}{xobj_entry} >> \
                     /Contents {content_id} 0 R{annots_entry} >>",
                    width, height
                )
                .into_bytes(),
            );
            page_ids.push(page_id);
        }
    }

    // Finalize Pages tree & Catalog.
    let kids = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    builder.set_object(
        pages_id,
        format!(
            "<< /Type /Pages /Kids [ {kids} ] /Count {} >>",
            page_ids.len()
        )
        .into_bytes(),
    );
    builder.set_object(
        catalog_id,
        format!("<< /Type /Catalog /Pages {pages_id} 0 R >>").into_bytes(),
    );

    // Emit /Info metadata dictionary.
    let mut info_dict = String::from("<< ");
    if let Some(title) = &info.title {
        let _ = write!(&mut info_dict, "/Title {} ", pdf_winansi_literal(title));
    }
    if let Some(author) = &info.author {
        let _ = write!(&mut info_dict, "/Author {} ", pdf_winansi_literal(author));
    }
    if let Some(subject) = &info.subject {
        let _ = write!(&mut info_dict, "/Subject {} ", pdf_winansi_literal(subject));
    }
    let creator = info.creator.as_deref().unwrap_or("IronDocuments");
    let _ = write!(
        &mut info_dict,
        "/Creator {} /Producer (IronDocuments PDF Writer) >>",
        pdf_winansi_literal(creator)
    );
    let info_id = builder.add_object(info_dict.into_bytes());

    Ok(builder.finish(catalog_id, info_id))
}

fn emit_display_ops(
    ops: &[RenderOp],
    xobj_by_name: &HashMap<String, (String, u32)>,
    used_xobjs: &mut Vec<(String, u32)>,
    out: &mut String,
) {
    for op in ops {
        match op {
            RenderOp::Save => {
                out.push_str("q\n");
            }
            RenderOp::Restore => {
                out.push_str("Q\n");
            }
            RenderOp::Clip { rect, subpaths } => {
                if subpaths.is_empty() {
                    let [x0, y0, x1, y1] = *rect;
                    let _ = writeln!(
                        out,
                        "{:.3} {:.3} {:.3} {:.3} re W n",
                        x0,
                        y0,
                        (x1 - x0).max(0.0),
                        (y1 - y0).max(0.0)
                    );
                } else {
                    emit_subpaths(subpaths, true, out);
                    out.push_str("W n\n");
                }
            }
            RenderOp::Fill {
                subpaths,
                color,
                even_odd,
            } => {
                if subpaths.is_empty() || color[3] <= 0.001 {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "{:.4} {:.4} {:.4} rg",
                    clamp01(color[0]),
                    clamp01(color[1]),
                    clamp01(color[2])
                );
                emit_subpaths(subpaths, true, out);
                out.push_str(if *even_odd { "f*\n" } else { "f\n" });
            }
            RenderOp::Stroke {
                subpaths,
                color,
                width,
            } => {
                if subpaths.is_empty() || color[3] <= 0.001 || *width <= 0.0 {
                    continue;
                }
                let _ = writeln!(
                    out,
                    "{:.4} {:.4} {:.4} RG {:.3} w",
                    clamp01(color[0]),
                    clamp01(color[1]),
                    clamp01(color[2]),
                    width
                );
                emit_subpaths(subpaths, false, out);
                out.push_str("S\n");
            }
            RenderOp::Text {
                text,
                x,
                y,
                size,
                rot,
                color,
                font,
                ..
            } => {
                if text.is_empty() || !size.is_finite() || *size <= 0.0 {
                    continue;
                }
                let font_key = map_font_key(font);
                let encoded = pdf_winansi_literal(text);
                let _ = writeln!(
                    out,
                    "BT\n/{font_key} {:.3} Tf\n{:.4} {:.4} {:.4} rg",
                    size,
                    clamp01(color[0]),
                    clamp01(color[1]),
                    clamp01(color[2])
                );
                if rot.abs() > 1e-5 {
                    let c = rot.cos();
                    let s = rot.sin();
                    let _ = writeln!(out, "{c:.5} {s:.5} {:.5} {c:.5} {x:.3} {y:.3} Tm", -s);
                } else {
                    let _ = writeln!(out, "1 0 0 1 {x:.3} {y:.3} Tm");
                }
                let _ = writeln!(out, "{encoded} Tj\nET");
            }
            RenderOp::Image {
                x,
                y,
                w,
                h,
                name,
                mat,
                ..
            } => {
                let Some((res_name, obj_id)) = xobj_by_name.get(name) else {
                    continue;
                };
                if !used_xobjs.iter().any(|(k, _)| k == res_name) {
                    used_xobjs.push((res_name.clone(), *obj_id));
                }
                let [a, b, c, d] = mat.unwrap_or([*w, 0.0, 0.0, *h]);
                let _ = writeln!(
                    out,
                    "q\n{a:.3} {b:.3} {c:.3} {d:.3} {x:.3} {y:.3} cm\n/{res_name} Do\nQ"
                );
            }
        }
    }
}

fn emit_subpaths(subpaths: &[Vec<[f64; 2]>], close: bool, out: &mut String) {
    for path in subpaths {
        let Some(first) = path.first() else {
            continue;
        };
        let _ = writeln!(out, "{:.3} {:.3} m", first[0], first[1]);
        for pt in &path[1..] {
            let _ = writeln!(out, "{:.3} {:.3} l", pt[0], pt[1]);
        }
        if close {
            out.push_str("h\n");
        }
    }
}

fn clamp01(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn map_font_key(font: &str) -> &'static str {
    let lower = font.to_ascii_lowercase();
    let bold = lower.contains("bold");
    let italic = lower.contains("italic") || lower.contains("oblique");
    if lower.contains("courier") || lower.contains("mono") || lower.contains("consolas") {
        match (bold, italic) {
            (false, false) => "F9",
            (true, false) => "F10",
            (false, true) => "F11",
            (true, true) => "F12",
        }
    } else if lower.contains("times") || lower.contains("serif") || lower.contains("georgia") {
        match (bold, italic) {
            (false, false) => "F5",
            (true, false) => "F6",
            (false, true) => "F7",
            (true, true) => "F8",
        }
    } else {
        match (bold, italic) {
            (false, false) => "F1",
            (true, false) => "F2",
            (false, true) => "F3",
            (true, true) => "F4",
        }
    }
}

/// Encode UTF-8 text into a PDF literal string using WinAnsiEncoding with
/// readable fallbacks for common typographic characters.
fn pdf_winansi_literal(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\u{00A0}' => bytes.push(0x20),
            '\u{20AC}' => bytes.push(0x80),
            '\u{201A}' => bytes.push(0x82),
            '\u{2026}' => bytes.push(0x85),
            '\u{2020}' => bytes.push(0x86),
            '\u{2021}' => bytes.push(0x87),
            '\u{2030}' => bytes.push(0x89),
            '\u{2018}' => bytes.push(0x91),
            '\u{2019}' => bytes.push(0x92),
            '\u{201C}' => bytes.push(0x93),
            '\u{201D}' => bytes.push(0x94),
            '\u{2022}' => bytes.push(0x95),
            '\u{2013}' => bytes.push(0x96),
            '\u{2014}' => bytes.push(0x97),
            '\u{2122}' => bytes.push(0x99),
            '\u{2212}' => bytes.push(b'-'),
            '\u{2611}' | '\u{2713}' => bytes.extend_from_slice(b"[x]"),
            '\u{2610}' => bytes.extend_from_slice(b"[ ]"),
            c if (c as u32) >= 0x20 && (c as u32) <= 0xFF => bytes.push(c as u8),
            '\t' => bytes.push(b' '),
            _ => bytes.push(b'?'),
        }
    }
    pdf_literal_bytes(&bytes)
}

fn pdf_literal_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 2);
    out.push('(');
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'(' => out.push_str("\\("),
            b')' => out.push_str("\\)"),
            b'\r' => out.push_str("\\r"),
            b'\n' => out.push_str("\\n"),
            0x20..=0x7E => out.push(b as char),
            other => {
                let _ = write!(&mut out, "\\{other:03o}");
            }
        }
    }
    out.push(')');
    out
}

/// Embed a JPEG or PNG asset into `builder` as a PDF Image XObject.
fn embed_asset(builder: &mut PdfBuilder, asset: &Asset) -> Option<u32> {
    if asset.bytes.len() >= 4 && asset.bytes[0] == 0xFF && asset.bytes[1] == 0xD8 {
        let (w, h, comps) = jpeg_dimensions(&asset.bytes)?;
        let cs = match comps {
            1 => "/DeviceGray",
            3 => "/DeviceRGB",
            4 => "/DeviceCMYK",
            _ => return None,
        };
        let dict = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} \
             /ColorSpace {cs} /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>",
            asset.bytes.len()
        );
        return Some(builder.add_raw_stream(&dict, &asset.bytes));
    }

    if asset.bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let decoded = decode_png_basic(&asset.bytes)?;
        let smask_ref = if let Some(alpha) = decoded.alpha {
            let compressed_alpha = miniz_oxide::deflate::compress_to_vec_zlib(&alpha, 6);
            let alpha_dict = format!(
                "<< /Type /XObject /Subtype /Image /Width {} /Height {} \
                 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>",
                decoded.width,
                decoded.height,
                compressed_alpha.len()
            );
            let smask_id = builder.add_raw_stream(&alpha_dict, &compressed_alpha);
            format!(" /SMask {smask_id} 0 R")
        } else {
            String::new()
        };
        let compressed_rgb = miniz_oxide::deflate::compress_to_vec_zlib(&decoded.rgb, 6);
        let dict = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode{smask_ref} /Length {} >>",
            decoded.width,
            decoded.height,
            compressed_rgb.len()
        );
        return Some(builder.add_raw_stream(&dict, &compressed_rgb));
    }

    None
}

fn jpeg_dimensions(data: &[u8]) -> Option<(u32, u32, u8)> {
    let mut i = 2usize;
    while i + 4 < data.len() {
        if data[i] != 0xFF {
            i += 1;
            continue;
        }
        while i < data.len() && data[i] == 0xFF {
            i += 1;
        }
        if i >= data.len() {
            break;
        }
        let marker = data[i];
        i += 1;
        if matches!(marker, 0xD8 | 0xD9 | 0x01 | 0xD0..=0xD7) {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > data.len() {
            break;
        }
        if matches!(marker, 0xC0..=0xC2) && seg_len >= 8 {
            let h = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
            let w = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            let comps = data[i + 7];
            if w > 0 && h > 0 {
                return Some((w, h, comps));
            }
        }
        i += seg_len;
    }
    None
}

struct DecodedPng {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
    alpha: Option<Vec<u8>>,
}

/// Minimal pure-Rust 8-bit non-interlaced PNG decoder (Grayscale, RGB, RGBA, Gray+Alpha).
fn decode_png_basic(data: &[u8]) -> Option<DecodedPng> {
    if data.len() < 33 || !data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return None;
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut interlace = 0u8;
    let mut idat = Vec::new();

    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes(data[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &data[pos + 4..pos + 8];
        let payload_start = pos + 8;
        let payload_end = payload_start.checked_add(len)?;
        if payload_end + 4 > data.len() {
            return None;
        }
        let payload = &data[payload_start..payload_end];
        match kind {
            b"IHDR" if payload.len() >= 13 => {
                width = u32::from_be_bytes(payload[0..4].try_into().ok()?);
                height = u32::from_be_bytes(payload[4..8].try_into().ok()?);
                bit_depth = payload[8];
                color_type = payload[9];
                interlace = payload[12];
            }
            b"IDAT" => idat.extend_from_slice(payload),
            b"IEND" => break,
            _ => {}
        }
        pos = payload_end + 4;
    }

    if width == 0 || height == 0 || bit_depth != 8 || interlace != 0 {
        return None;
    }
    let bpp: usize = match color_type {
        0 => 1, // Gray
        2 => 3, // RGB
        4 => 2, // Gray + Alpha
        6 => 4, // RGBA
        _ => return None,
    };
    let stride = (width as usize).checked_mul(bpp)?;
    let expected = (height as usize).checked_mul(stride.checked_add(1)?)?;
    if expected > 64 * 1024 * 1024 {
        return None;
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&idat, expected).ok()?;
    if raw.len() < expected {
        return None;
    }

    let mut prev = vec![0u8; stride];
    let mut cur = vec![0u8; stride];
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    let mut alpha = if matches!(color_type, 4 | 6) {
        Some(Vec::with_capacity(pixel_count))
    } else {
        None
    };

    for row in 0..height as usize {
        let row_start = row * (stride + 1);
        let filter = raw[row_start];
        let src = &raw[row_start + 1..row_start + 1 + stride];
        for i in 0..stride {
            let left = if i >= bpp { cur[i - bpp] } else { 0 };
            let up = prev[i];
            let up_left = if i >= bpp { prev[i - bpp] } else { 0 };
            let recon = match filter {
                0 => src[i],
                1 => src[i].wrapping_add(left),
                2 => src[i].wrapping_add(up),
                3 => src[i].wrapping_add(((left as u16 + up as u16) / 2) as u8),
                4 => src[i].wrapping_add(paeth(left, up, up_left)),
                _ => return None,
            };
            cur[i] = recon;
        }
        match color_type {
            0 => {
                for &g in &cur {
                    rgb.extend_from_slice(&[g, g, g]);
                }
            }
            2 => rgb.extend_from_slice(&cur),
            4 => {
                for pair in cur.as_chunks::<2>().0 {
                    rgb.extend_from_slice(&[pair[0], pair[0], pair[0]]);
                    if let Some(a) = &mut alpha {
                        a.push(pair[1]);
                    }
                }
            }
            6 => {
                for px in cur.as_chunks::<4>().0 {
                    rgb.extend_from_slice(&px[0..3]);
                    if let Some(a) = &mut alpha {
                        a.push(px[3]);
                    }
                }
            }
            _ => return None,
        }
        std::mem::swap(&mut prev, &mut cur);
    }

    Some(DecodedPng {
        width,
        height,
        rgb,
        alpha,
    })
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

struct PdfBuilder {
    objects: Vec<Vec<u8>>,
}

impl PdfBuilder {
    fn new() -> Self {
        Self {
            objects: Vec::new(),
        }
    }

    fn reserve(&mut self) -> u32 {
        self.objects.push(Vec::new());
        self.objects.len() as u32
    }

    fn set_object(&mut self, id: u32, body: Vec<u8>) {
        self.objects[(id - 1) as usize] = body;
    }

    fn add_object(&mut self, body: Vec<u8>) -> u32 {
        self.objects.push(body);
        self.objects.len() as u32
    }

    fn add_stream(&mut self, data: &[u8], compress: bool) -> u32 {
        if compress && !data.is_empty() {
            let compressed = miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
            let dict = format!("<< /Filter /FlateDecode /Length {} >>", compressed.len());
            self.add_raw_stream(&dict, &compressed)
        } else {
            let dict = format!("<< /Length {} >>", data.len());
            self.add_raw_stream(&dict, data)
        }
    }

    fn add_raw_stream(&mut self, dict: &str, stream_bytes: &[u8]) -> u32 {
        let mut body = Vec::with_capacity(dict.len() + stream_bytes.len() + 24);
        body.extend_from_slice(dict.as_bytes());
        body.extend_from_slice(b"\nstream\n");
        body.extend_from_slice(stream_bytes);
        body.extend_from_slice(b"\nendstream");
        self.add_object(body)
    }

    fn finish(self, catalog_id: u32, info_id: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(8192);
        out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
        let mut offsets = Vec::with_capacity(self.objects.len() + 1);
        offsets.push(0usize);

        for (idx, body) in self.objects.iter().enumerate() {
            offsets.push(out.len());
            let obj_num = idx + 1;
            out.extend_from_slice(format!("{obj_num} 0 obj\n").as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }

        let xref_offset = out.len();
        let total = self.objects.len() + 1;
        out.extend_from_slice(format!("xref\n0 {total}\n0000000000 65535 f \n").as_bytes());
        for &offset in &offsets[1..] {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {total} /Root {catalog_id} 0 R /Info {info_id} 0 R >>\n\
                 startxref\n{xref_offset}\n%%EOF\n"
            )
            .as_bytes(),
        );
        out
    }
}
