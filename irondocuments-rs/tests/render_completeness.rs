// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for render engine completeness:
//! - `/Alpha` soft masks (fills, images, and `/TR` transfer functions)
//! - Soft-masked strokes (both inside transparency groups and directly on the page)
//! - `Tr` 4–7 text clipping paths (embedded glyph outlines, `TJ` kerns, and safe fallback)

use irondocuments::engine::{RenderOp, extract_display_list, extract_page_textures};

/// Encrypt bytes with the PostScript Type 1 cipher (`key = 55665` for eexec,
/// `key = 4330` for charstrings) with `iv_len` prefix bytes.
fn type1_encrypt(key: u16, iv_len: usize, plain: &[u8]) -> Vec<u8> {
    let mut r = key;
    let iv = [0xAAu8, 0xBB, 0xCC, 0xDD];
    let mut out = Vec::with_capacity(plain.len() + iv_len);
    for &b in iv[..iv_len].iter().chain(plain.iter()) {
        let c = b ^ ((r >> 8) as u8);
        out.push(c);
        r = (c as u16)
            .wrapping_add(r)
            .wrapping_mul(52845)
            .wrapping_add(22719);
    }
    out
}

/// Encode a signed integer in Type 1 charstring format.
fn push_cs_int(out: &mut Vec<u8>, v: i32) {
    if (-107..=107).contains(&v) {
        out.push((v + 139) as u8);
    } else if (108..=1131).contains(&v) {
        let n = v - 108;
        out.push((247 + n / 256) as u8);
        out.push((n % 256) as u8);
    } else if (-1131..=-108).contains(&v) {
        let n = -v - 108;
        out.push((251 + n / 256) as u8);
        out.push((n % 256) as u8);
    } else {
        out.push(255);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// Build a tiny, valid embedded Type 1 `/FontFile` program with two glyphs:
/// - `/I` (code 73): solid vertical bar `x in [100, 300], y in [0, 700]`, advance 400
/// - `/O` (code 79): square ring outer `[100..700, 0..700]` with hole `[250..550, 150..550]`,
///   advance 800
fn build_minimal_type1_font() -> (Vec<u8>, usize, usize) {
    let clear = concat!(
        "%!PS-AdobeFont-1.0: ClipTest 001.000\n",
        "8 dict begin\n",
        "/FontName /ClipTest def\n",
        "/FontType 1 def\n",
        "/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n",
        "/Encoding 256 array\n",
        "0 1 255 {1 index exch /.notdef put} for\n",
        "dup 73 /I put\n",
        "dup 79 /O put\n",
        "readonly def\n",
        "currentdict end\n",
        "currentfile eexec\n",
    );

    // `/I`: hsbw(0, 400), rmoveto(100, 0), hlineto(200), vlineto(700), hlineto(-200), closepath, endchar
    let mut cs_i = Vec::new();
    push_cs_int(&mut cs_i, 0);
    push_cs_int(&mut cs_i, 400);
    cs_i.push(13); // hsbw
    push_cs_int(&mut cs_i, 100);
    push_cs_int(&mut cs_i, 0);
    cs_i.push(21); // rmoveto
    push_cs_int(&mut cs_i, 200);
    cs_i.push(6); // hlineto -> (300, 0)
    push_cs_int(&mut cs_i, 700);
    cs_i.push(7); // vlineto -> (300, 700)
    push_cs_int(&mut cs_i, -200);
    cs_i.push(6); // hlineto -> (100, 700)
    cs_i.push(9); // closepath
    cs_i.push(14); // endchar

    // `/O`: outer [100..700, 0..700] CCW, inner hole [250..550, 150..550] CW
    let mut cs_o = Vec::new();
    push_cs_int(&mut cs_o, 0);
    push_cs_int(&mut cs_o, 800);
    cs_o.push(13); // hsbw
    push_cs_int(&mut cs_o, 100);
    push_cs_int(&mut cs_o, 0);
    cs_o.push(21); // rmoveto -> (100, 0)
    push_cs_int(&mut cs_o, 600);
    cs_o.push(6); // hlineto -> (700, 0)
    push_cs_int(&mut cs_o, 700);
    cs_o.push(7); // vlineto -> (700, 700)
    push_cs_int(&mut cs_o, -600);
    cs_o.push(6); // hlineto -> (100, 700)
    cs_o.push(9); // closepath (pen at (100, 700))
    push_cs_int(&mut cs_o, 150);
    push_cs_int(&mut cs_o, -550);
    cs_o.push(21); // rmoveto -> (250, 150)
    push_cs_int(&mut cs_o, 400);
    cs_o.push(7); // vlineto -> (250, 550)
    push_cs_int(&mut cs_o, 300);
    cs_o.push(6); // hlineto -> (550, 550)
    push_cs_int(&mut cs_o, -400);
    cs_o.push(7); // vlineto -> (550, 150)
    cs_o.push(9); // closepath
    cs_o.push(14); // endchar

    let enc_i = type1_encrypt(4330, 0, &cs_i);
    let enc_o = type1_encrypt(4330, 0, &cs_o);

    let mut private = Vec::new();
    private.extend_from_slice(
        b"dup /Private 4 dict dup begin\n/lenIV 0 def\n/CharStrings 2 dict dup begin\n",
    );
    private.extend_from_slice(format!("/I {} RD ", enc_i.len()).as_bytes());
    private.extend_from_slice(&enc_i);
    private.extend_from_slice(b" ND\n");
    private.extend_from_slice(format!("/O {} RD ", enc_o.len()).as_bytes());
    private.extend_from_slice(&enc_o);
    private.extend_from_slice(b" ND\nend\nend\nmark currentfile closefile\n");

    let encrypted = type1_encrypt(55665, 4, &private);
    let mut program = clear.as_bytes().to_vec();
    program.extend_from_slice(&encrypted);
    (program, clear.len(), encrypted.len())
}

/// Assemble a clean single-page PDF with valid xref offsets.
fn assemble_pdf(objects: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = b"%PDF-1.5\n".to_vec();
    let max_id = objects.iter().map(|(id, _)| *id).max().unwrap_or(0);
    let mut offsets = vec![0usize; max_id as usize + 1];
    for (id, body) in objects {
        offsets[*id as usize] = out.len();
        out.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", max_id + 1).as_bytes());
    for off in offsets.iter().skip(1) {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{xref_pos}\n%%EOF\n",
            max_id + 1
        )
        .as_bytes(),
    );
    out
}

fn stream_obj(dict_entries: &str, data: &[u8]) -> Vec<u8> {
    let mut out = format!("<<{dict_entries}/Length {}>>\nstream\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\nendstream");
    out
}

#[test]
fn alpha_soft_mask_uses_alpha_channel_ignoring_black_fill_color() {
    // Black fill (`0 0 0 rg`) with `ca 0.4` on the left half [0..50, 0..100].
    // Under `/Luminosity`, black gives 0 coverage; under `/Alpha`, coverage is 0.4.
    let mask_stream = b"/GMask gs 0 0 0 rg 0 0 50 100 re f";
    let page_stream = b"/GPage gs 1 0 0 rg 0 0 100 100 re f";

    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Resources<</ExtGState<</GPage 5 0 R>>>>>>"
                .to_vec(),
        ),
        (4, stream_obj("", page_stream)),
        (5, b"<</Type/ExtGState/SMask<</Type/Mask/S/Alpha/G 6 0 R>>>>".to_vec()),
        (
            6,
            stream_obj(
                "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>/Resources<</ExtGState<</GMask 7 0 R>>>>",
                mask_stream,
            ),
        ),
        (7, b"<</Type/ExtGState/ca 0.4>>".to_vec()),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let reds: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Fill {
                subpaths, color, ..
            } if color[0] > 0.5 => Some((subpaths, *color)),
            _ => None,
        })
        .collect();
    assert_eq!(reds.len(), 1, "expected one masked fill piece: {ops:?}");
    assert!(
        (reds[0].1[3] - 0.4).abs() < 0.01,
        "alpha soft mask should use ca=0.4 regardless of black fill RGB: {:?}",
        reds[0].1
    );
    let max_x = reds[0]
        .0
        .iter()
        .flatten()
        .map(|p| p[0])
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (max_x - 50.0).abs() < 1e-6,
        "fill should be clipped to left half x<=50, got {max_x}"
    );
}

#[test]
fn alpha_soft_mask_from_image_reads_smask_alpha_and_op_alpha() {
    // 2x1 black RGB image with an image /SMask [255, 0] painted at ca=0.5.
    // Under /S /Alpha, the left half must have coverage 0.5 and the right half 0.0.
    let mask_stream = b"q /GHalf gs 100 0 0 100 0 0 cm /ImMask Do Q";
    let page_stream = b"/GPage gs 0 0 1 rg 0 0 100 100 re f";

    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Resources<</ExtGState<</GPage 5 0 R>>>>>>"
                .to_vec(),
        ),
        (4, stream_obj("", page_stream)),
        (5, b"<</Type/ExtGState/SMask<</Type/Mask/S/Alpha/G 6 0 R>>>>".to_vec()),
        (
            6,
            stream_obj(
                "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>/Resources<</ExtGState<</GHalf 7 0 R>>/XObject<</ImMask 8 0 R>>>>",
                mask_stream,
            ),
        ),
        (7, b"<</Type/ExtGState/ca 0.5>>".to_vec()),
        (
            8,
            stream_obj(
                "/Type/XObject/Subtype/Image/Width 2/Height 1/ColorSpace/DeviceRGB/BitsPerComponent 8/SMask 9 0 R",
                &[0, 0, 0, 0, 0, 0],
            ),
        ),
        (
            9,
            stream_obj(
                "/Type/XObject/Subtype/Image/Width 2/Height 1/ColorSpace/DeviceGray/BitsPerComponent 8",
                &[255, 0],
            ),
        ),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let blues: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Fill {
                subpaths, color, ..
            } if color[2] > 0.5 => Some((subpaths, *color)),
            _ => None,
        })
        .collect();
    assert!(!blues.is_empty(), "expected masked blue cells: {ops:?}");
    let max_x = blues
        .iter()
        .flat_map(|(sps, _)| sps.iter().flatten().map(|p| p[0]))
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        max_x <= 50.1,
        "only the alpha-opaque left half should survive, reached x={max_x}"
    );
    for (_, color) in &blues {
        assert!(
            (color[3] - 0.5).abs() < 0.02,
            "image op ca=0.5 should scale alpha-mask coverage to 0.5: {color:?}"
        );
    }
}

#[test]
fn soft_mask_transfer_function_inverts_coverage() {
    // Mask fill has alpha 0.25; /TR maps t -> 1 - t, so effective coverage is 0.75.
    let mask_stream = b"/GMask gs 0 0 0 rg 0 0 100 100 re f";
    let page_stream = b"/GPage gs 0 1 0 rg 0 0 100 100 re f";

    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Resources<</ExtGState<</GPage 5 0 R>>>>>>"
                .to_vec(),
        ),
        (4, stream_obj("", page_stream)),
        (
            5,
            b"<</Type/ExtGState/SMask<</Type/Mask/S/Alpha/G 6 0 R/TR<</FunctionType 2/Domain[0 1]/C0[1]/C1[0]/N 1>>>>>>"
                .to_vec(),
        ),
        (
            6,
            stream_obj(
                "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>/Resources<</ExtGState<</GMask 7 0 R>>>>",
                mask_stream,
            ),
        ),
        (7, b"<</Type/ExtGState/ca 0.25>>".to_vec()),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let greens: Vec<[f64; 4]> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Fill { color, .. } if color[1] > 0.5 => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(greens.len(), 1, "{ops:?}");
    assert!(
        (greens[0][3] - 0.75).abs() < 0.01,
        "expected /TR to invert 0.25 to 0.75, got {:?}",
        greens[0]
    );
}

#[test]
fn soft_mask_cuts_strokes_inside_a_masked_group() {
    for (subtype, mask_stream) in [
        ("Luminosity", b"0.5 g 0 0 50 100 re f".as_slice()),
        ("Alpha", b"/GMask gs 0 0 0 rg 0 0 50 100 re f".as_slice()),
    ] {
        let group_stream = b"2 w 1 0 0 RG 0 50 m 100 50 l S";
        let page_stream = b"/GPage gs /FmGrp Do";

        let pdf = assemble_pdf(&[
            (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
            (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
            (
                3,
                b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Resources<</ExtGState<</GPage 5 0 R>>/XObject<</FmGrp 8 0 R>>>>>>"
                    .to_vec(),
            ),
            (4, stream_obj("", page_stream)),
            (
                5,
                format!("<</Type/ExtGState/SMask<</Type/Mask/S/{subtype}/G 6 0 R>>>>").into_bytes(),
            ),
            (
                6,
                stream_obj(
                    "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>/Resources<</ExtGState<</GMask 7 0 R>>>>",
                    mask_stream,
                ),
            ),
            (7, b"<</Type/ExtGState/ca 0.5>>".to_vec()),
            (
                8,
                stream_obj(
                    "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>",
                    group_stream,
                ),
            ),
        ]);

        let ops = extract_display_list(&pdf, 1).expect("display list").ops;
        let strokes: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                RenderOp::Stroke {
                    subpaths,
                    color,
                    width,
                } => Some((subpaths, *color, *width)),
                _ => None,
            })
            .collect();
        assert_eq!(
            strokes.len(),
            1,
            "{subtype}: expected one masked stroke piece: {ops:?}"
        );
        assert!(
            (strokes[0].1[3] - 0.5).abs() < 0.01,
            "{subtype}: stroke alpha should be modulated by 0.5: {:?}",
            strokes[0].1
        );
        assert!((strokes[0].2 - 2.0).abs() < 1e-6);
        let xs: Vec<f64> = strokes[0].0.iter().flatten().map(|p| p[0]).collect();
        let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        assert!(
            min_x.abs() < 1e-6 && (max_x - 50.0).abs() < 1e-6,
            "{subtype}: stroke should be clipped to [0, 50], got [{min_x}, {max_x}]"
        );
    }
}

#[test]
fn soft_mask_cuts_plain_strokes_directly_on_the_page() {
    let mask_stream = b"/GMask gs 0 0 0 rg 20 0 50 100 re f";
    let page_stream = b"/GPage gs 3 w 0 0 1 RG 0 50 m 100 50 l S";

    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Resources<</ExtGState<</GPage 5 0 R>>>>>>"
                .to_vec(),
        ),
        (4, stream_obj("", page_stream)),
        (5, b"<</Type/ExtGState/SMask<</Type/Mask/S/Alpha/G 6 0 R>>>>".to_vec()),
        (
            6,
            stream_obj(
                "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>/Resources<</ExtGState<</GMask 7 0 R>>>>",
                mask_stream,
            ),
        ),
        (7, b"<</Type/ExtGState/ca 0.6>>".to_vec()),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let strokes: Vec<_> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Stroke {
                subpaths, color, ..
            } => Some((subpaths, *color)),
            _ => None,
        })
        .collect();
    assert_eq!(strokes.len(), 1, "{ops:?}");
    assert!((strokes[0].1[3] - 0.6).abs() < 0.01);
    let xs: Vec<f64> = strokes[0].0.iter().flatten().map(|p| p[0]).collect();
    let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (min_x - 20.0).abs() < 1e-6 && (max_x - 70.0).abs() < 1e-6,
        "plain stroke should clip to mask [20, 70], got [{min_x}, {max_x}]"
    );
}

/// Build a PDF containing our embedded Type 1 font (`/F1`, glyphs `/I` and `/O`)
/// and a 1x1 red image (`/Im`), running `page_stream`.
fn pdf_with_embedded_type1_font(page_stream: &[u8]) -> Vec<u8> {
    let (font_bytes, len1, len2) = build_minimal_type1_font();
    assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>/XObject<</Im 8 0 R>>>>>>"
                .to_vec(),
        ),
        (4, stream_obj("", page_stream)),
        (
            5,
            b"<</Type/Font/Subtype/Type1/BaseFont/ClipTest/FirstChar 73/LastChar 79/Widths[400 0 0 0 0 0 800]/FontDescriptor 6 0 R>>"
                .to_vec(),
        ),
        (
            6,
            b"<</Type/FontDescriptor/FontName/ClipTest/Flags 32/FontBBox[0 0 800 700]/FontFile 7 0 R>>"
                .to_vec(),
        ),
        (
            7,
            stream_obj(&format!("/Length1 {len1}/Length2 {len2}/Length3 0"), &font_bytes),
        ),
        (
            8,
            stream_obj(
                "/Type/XObject/Subtype/Image/Width 1/Height 1/ColorSpace/DeviceRGB/BitsPerComponent 8",
                &[255, 0, 0],
            ),
        ),
    ])
}

#[test]
fn text_clip_tr7_emits_embedded_glyph_clip_and_allows_image_and_fill() {
    // At 100pt starting at (10, 20):
    //   'O' outer [20..80, 20..90] + hole [35..65, 35..75], advance 80 -> pen = 80
    //   'I' bar   [100..120, 20..90]
    let page = b"q BT /F1 100 Tf 1 0 0 1 10 20 Tm 7 Tr (OI) Tj ET 1 0 0 rg 0 0 200 200 re f 200 0 0 200 0 0 cm /Im Do Q";
    let pdf = pdf_with_embedded_type1_font(page);
    let ops = extract_display_list(&pdf, 1).expect("display list").ops;

    assert!(
        !ops.iter().any(|op| matches!(op, RenderOp::Text { .. })),
        "Tr 7 is invisible and must not emit RenderOp::Text: {ops:?}"
    );
    let clips: Vec<([f64; 4], usize)> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Clip { rect, subpaths } => Some((*rect, subpaths.len())),
            _ => None,
        })
        .collect();
    assert_eq!(clips.len(), 1, "expected one text clip op: {ops:?}");
    let (rect, contour_count) = clips[0];
    assert_eq!(
        contour_count, 3,
        "expected 3 contours (O outer, O hole, I bar): {ops:?}"
    );
    assert!(
        (rect[0] - 20.0).abs() < 1e-3
            && (rect[1] - 20.0).abs() < 1e-3
            && (rect[2] - 120.0).abs() < 1e-3
            && (rect[3] - 90.0).abs() < 1e-3,
        "glyph clip bbox should be [20, 20, 120, 90], got {rect:?}"
    );
    assert!(
        ops.iter().any(|op| matches!(op, RenderOp::Fill { .. })),
        "fill under resolved text clip must be emitted"
    );
    assert!(
        ops.iter().any(|op| matches!(op, RenderOp::Image { .. })),
        "image under resolved text clip must be emitted, not declined: {ops:?}"
    );
    assert!(matches!(ops.last(), Some(RenderOp::Restore)));
}

#[test]
fn text_clip_tr4_paints_text_and_clips_following_artwork() {
    let page = b"q BT /F1 100 Tf 1 0 0 1 10 20 Tm 4 Tr (I) Tj ET 0 1 0 rg 0 0 200 200 re f Q";
    let pdf = pdf_with_embedded_type1_font(page);
    let ops = extract_display_list(&pdf, 1).expect("display list").ops;

    assert!(
        ops.iter()
            .any(|op| matches!(op, RenderOp::Text { text, .. } if text == "I")),
        "Tr 4 must paint the text run as well as clip: {ops:?}"
    );
    let clip_subpaths: usize = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Clip { subpaths, .. } => Some(subpaths.len()),
            _ => None,
        })
        .sum();
    assert_eq!(
        clip_subpaths, 1,
        "Tr 4 must emit the glyph clip contour: {ops:?}"
    );
}

#[test]
fn text_clip_tr7_with_tj_array_kerning_places_glyphs_accurately() {
    // At 100pt starting at (0, 0):
    //   First 'I': bar [10..30, 0..70], advance 40
    //   TJ adjustment -500 -> +0.5em = +50 -> second 'I' starts at x = 90
    //   Second 'I': bar [100..120, 0..70]
    let page = b"q BT /F1 100 Tf 7 Tr [(I) -500 (I)] TJ ET 0 0 200 200 re f Q";
    let pdf = pdf_with_embedded_type1_font(page);
    let ops = extract_display_list(&pdf, 1).expect("display list").ops;

    let clip = ops
        .iter()
        .find_map(|op| match op {
            RenderOp::Clip { rect, subpaths } => Some((*rect, subpaths.clone())),
            _ => None,
        })
        .expect("TJ under Tr 7 should emit RenderOp::Clip");
    assert_eq!(clip.1.len(), 2, "two 'I' contours expected: {:?}", clip.1);
    assert!(
        (clip.0[0] - 10.0).abs() < 1e-3 && (clip.0[2] - 120.0).abs() < 1e-3,
        "TJ kern should place second 'I' at [100, 120], got bbox {:?}",
        clip.0
    );
}

#[test]
fn text_clip_with_unresolvable_custom_font_safely_declines_image() {
    // Unembedded font with a non-standard name that cannot be substituted:
    // image inside q...Q must be declined rather than painting an unclipped rectangle,
    // while an image after Q must still be drawn.
    let page =
        b"q BT /F1 48 Tf 7 Tr (HELLO) Tj ET 100 0 0 100 0 0 cm /Im Do Q 50 0 0 50 0 0 cm /Im Do";
    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>/XObject<</Im 6 0 R>>>>>>"
                .to_vec(),
        ),
        (4, stream_obj("", page)),
        (
            5,
            b"<</Type/Font/Subtype/Type1/BaseFont/UnembeddedCustomNoSubstituteXYZ>>".to_vec(),
        ),
        (
            6,
            stream_obj(
                "/Type/XObject/Subtype/Image/Width 1/Height 1/ColorSpace/DeviceRGB/BitsPerComponent 8",
                &[0, 0, 255],
            ),
        ),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let images: Vec<(f64, f64)> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Image { w, h, .. } => Some((*w, *h)),
            _ => None,
        })
        .collect();
    assert_eq!(
        images,
        vec![(50.0, 50.0)],
        "image under unresolvable text clip must be declined, while post-Q image paints: {ops:?}"
    );
}

#[test]
fn annotation_appearance_aligns_bbox_and_matrix_to_rect_with_cropbox() {
    // Page MediaBox [0 0 300 300], CropBox [10 20 210 220] -> view origin (10, 20).
    // Stamp 1 at Rect [60 70 160 120] -> view space [50, 50, 150, 100], BBox [0 0 50 25] (2x scale).
    // Stamp 2 at Rect [160 120 210 220] -> view space [150, 100, 200, 200], rotated 90 deg via Matrix.
    let ap1 = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 50 25]",
        b"1 0 0 rg 0 0 50 25 re f",
    );
    let ap2 = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 50 25]/Matrix[0 1 -1 0 25 0]",
        b"0 0 1 rg 0 0 50 25 re f",
    );
    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 300]/CropBox[10 20 210 220]/Annots[4 0 R 5 0 R]>>"
                .to_vec(),
        ),
        (
            4,
            b"<</Type/Annot/Subtype/Stamp/Rect[60 70 160 120]/AP<</N 6 0 R>>>>".to_vec(),
        ),
        (
            5,
            b"<</Type/Annot/Subtype/Stamp/Rect[160 120 210 220]/AP<</N 7 0 R>>>>".to_vec(),
        ),
        (6, ap1),
        (7, ap2),
    ]);

    // Also verifies pages with no /Contents stream still paint their annotations.
    let dl = extract_display_list(&pdf, 1).expect("display list");
    let fills: Vec<([f64; 4], [f64; 4])> = dl
        .ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Fill {
                subpaths, color, ..
            } => {
                let pts: Vec<[f64; 2]> = subpaths.iter().flatten().copied().collect();
                let x0 = pts.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
                let y0 = pts.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
                let x1 = pts.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
                let y1 = pts.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
                Some(([x0, y0, x1, y1], *color))
            }
            _ => None,
        })
        .collect();

    assert_eq!(fills.len(), 2, "expected both stamp fills: {:?}", dl.ops);
    let (rect1, col1) = fills[0];
    assert!(
        (rect1[0] - 50.0).abs() < 1e-3
            && (rect1[1] - 50.0).abs() < 1e-3
            && (rect1[2] - 150.0).abs() < 1e-3
            && (rect1[3] - 100.0).abs() < 1e-3,
        "stamp 1 misaligned: {rect1:?}"
    );
    assert!((col1[0] - 1.0).abs() < 1e-3 && col1[1] < 1e-3 && col1[2] < 1e-3);

    let (rect2, col2) = fills[1];
    assert!(
        (rect2[0] - 150.0).abs() < 1e-3
            && (rect2[1] - 100.0).abs() < 1e-3
            && (rect2[2] - 200.0).abs() < 1e-3
            && (rect2[3] - 200.0).abs() < 1e-3,
        "rotated stamp 2 misaligned: {rect2:?}"
    );
    assert!(col2[0] < 1e-3 && col2[1] < 1e-3 && (col2[2] - 1.0).abs() < 1e-3);
}

#[test]
fn annotation_appearance_subdict_selects_state_and_inherits_acroform_dr() {
    // Checkbox 1: /AS /Yes -> draws green checkmark fill.
    // Checkbox 2: /AS /Off (not in /N subdict) -> draws nothing.
    // Text widget: /AP /N omits /Font and relies on /Catalog /AcroForm /DR /Font /Helv.
    let yes_ap = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 12 12]",
        b"0 0.6 0 rg 2 2 8 8 re f",
    );
    let text_ap = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 120 20]/Resources<</ProcSet[/PDF/Text]>>",
        b"BT /Helv 12 Tf 4 5 Td (Approved) Tj ET",
    );
    let pdf = assemble_pdf(&[
        (
            1,
            b"<</Type/Catalog/Pages 2 0 R/AcroForm<</DR<</Font<</Helv 9 0 R>>>>>>>>".to_vec(),
        ),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Annots[4 0 R 5 0 R 6 0 R]>>"
                .to_vec(),
        ),
        (
            4,
            b"<</Type/Annot/Subtype/Widget/FT/Btn/Rect[10 10 22 22]/AS/Yes/AP<</N<</Yes 7 0 R>>>>>>"
                .to_vec(),
        ),
        (
            5,
            b"<</Type/Annot/Subtype/Widget/FT/Btn/Rect[30 10 42 22]/AS/Off/AP<</N<</Yes 7 0 R>>>>>>"
                .to_vec(),
        ),
        (
            6,
            b"<</Type/Annot/Subtype/Widget/FT/Tx/Rect[50 10 170 30]/AP<</N 8 0 R>>>>".to_vec(),
        ),
        (7, yes_ap),
        (8, text_ap),
        (
            9,
            b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_vec(),
        ),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let fill_count = ops
        .iter()
        .filter(|op| matches!(op, RenderOp::Fill { .. }))
        .count();
    assert_eq!(
        fill_count, 1,
        "only checked box (/AS /Yes) should paint, not /Off: {ops:?}"
    );
    let widget_text: Vec<(&str, &str)> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Text { text, font, .. } => Some((text.as_str(), font.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        widget_text,
        vec![("Approved", "Helvetica")],
        "text widget must inherit /Helv from /AcroForm /DR: {ops:?}"
    );
}

#[test]
fn annotation_appearance_skips_hidden_noview_popup_and_softens_opaque_highlight() {
    // 1. Opaque Highlight (yellow under /BM /Multiply) -> softened to translucent 0.35 alpha.
    // 2. Highlight with explicit 0.4 ca -> stays 0.4 (not double-faded).
    // 3. Hidden (/F 2) Square -> skipped.
    // 4. NoView (/F 32) Stamp -> skipped.
    // 5. Popup with /AP /N -> skipped.
    let hl_opaque = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 80 14]/Resources<</ExtGState<</GS0<</BM/Multiply>>>>>>",
        b"/GS0 gs 1 1 0 rg 0 0 80 14 re f",
    );
    let hl_alpha = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 80 14]/Resources<</ExtGState<</GS1<</ca 0.4>>>>>>",
        b"/GS1 gs 0 1 0 rg 0 0 80 14 re f",
    );
    let ignored_ap = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 40 40]",
        b"1 0 0 rg 0 0 40 40 re f",
    );
    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Annots[4 0 R 5 0 R 6 0 R 7 0 R 8 0 R]>>"
                .to_vec(),
        ),
        (
            4,
            b"<</Type/Annot/Subtype/Highlight/Rect[10 100 90 114]/AP<</N 9 0 R>>>>".to_vec(),
        ),
        (
            5,
            b"<</Type/Annot/Subtype/Highlight/Rect[10 70 90 84]/AP<</N 10 0 R>>>>".to_vec(),
        ),
        (
            6,
            b"<</Type/Annot/Subtype/Square/F 2/Rect[10 10 50 50]/AP<</N 11 0 R>>>>".to_vec(),
        ),
        (
            7,
            b"<</Type/Annot/Subtype/Stamp/F 32/Rect[60 10 100 50]/AP<</N 11 0 R>>>>".to_vec(),
        ),
        (
            8,
            b"<</Type/Annot/Subtype/Popup/Rect[110 10 150 50]/AP<</N 11 0 R>>>>".to_vec(),
        ),
        (9, hl_opaque),
        (10, hl_alpha),
        (11, ignored_ap),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let fills: Vec<[f64; 4]> = ops
        .iter()
        .filter_map(|op| match op {
            RenderOp::Fill { color, .. } => Some(*color),
            _ => None,
        })
        .collect();
    assert_eq!(
        fills.len(),
        2,
        "hidden, noview, and popup annotations must be skipped: {ops:?}"
    );
    assert!(
        (fills[0][3] - 0.35).abs() < 1e-3,
        "opaque Multiply highlight must soften to 0.35 alpha: {:?}",
        fills[0]
    );
    assert!(
        (fills[1][3] - 0.4).abs() < 1e-3,
        "explicit 0.4 alpha highlight must not be double-faded: {:?}",
        fills[1]
    );
}

#[test]
fn annotation_appearance_image_stamp_surfaces_in_page_textures() {
    let img = stream_obj(
        "/Type/XObject/Subtype/Image/Width 2/Height 2/ColorSpace/DeviceRGB/BitsPerComponent 8",
        &[255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 0],
    );
    let stamp_ap = stream_obj(
        "/Type/XObject/Subtype/Form/BBox[0 0 40 20]/Resources<</XObject<</StampIm 6 0 R>>>>",
        b"q 40 0 0 20 0 0 cm /StampIm Do Q",
    );
    let pdf = assemble_pdf(&[
        (1, b"<</Type/Catalog/Pages 2 0 R>>".to_vec()),
        (2, b"<</Type/Pages/Kids[3 0 R]/Count 1>>".to_vec()),
        (
            3,
            b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Annots[4 0 R]>>".to_vec(),
        ),
        (
            4,
            b"<</Type/Annot/Subtype/Stamp/Rect[20 30 100 70]/AP<</N 5 0 R>>>>".to_vec(),
        ),
        (5, stamp_ap),
        (6, img),
    ]);

    let ops = extract_display_list(&pdf, 1).expect("display list").ops;
    let img_name = ops
        .iter()
        .find_map(|op| match op {
            RenderOp::Image { name, .. } => Some(name.clone()),
            _ => None,
        })
        .expect("stamp appearance image op should be emitted");

    let textures = extract_page_textures(&pdf, 1).expect("textures");
    assert!(
        textures
            .iter()
            .any(|t| t.name == img_name && t.width == 2 && t.height == 2),
        "extract_page_textures must include image XObjects from annotation /AP /N streams; wanted `{img_name}`, got {:?}",
        textures.iter().map(|t| &t.name).collect::<Vec<_>>()
    );
}
