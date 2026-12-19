// SPDX-License-Identifier: AGPL-3.0-or-later
//! Painting a document page through Dewey's [`Painter`].
//!
//! This is the whole bridge between the two halves of the system, and it is
//! deliberately small: the engine already flattens curves, resolves clips and
//! places glyphs, so a page arrives as a flat list of fills, strokes, text runs
//! and images. Nothing here knows what a PDF is.
//!
//! Two coordinate systems meet here. Documents are y-up with the origin at the
//! bottom left; screens are y-down from the top left. Every op is flipped
//! exactly once, in [`Transform::point`], rather than at each use — getting
//! this wrong in one arm and not another produces a page that is subtly,
//! maddeningly upside down in places.

use dewey::core::{Color, Position, Rect};
use dewey::paint::{ImageData, Painter};
use irondocuments::engine::{DisplayList, RenderOp};

/// How a document page fits inside its viewport at 100% zoom (`zoom == 1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZoomMode {
    /// Scale the page to match the viewport width (top-aligned when taller than the viewport).
    #[default]
    FitWidth,
    /// Scale the whole page to fit inside both width and height of the viewport.
    FitPage,
}

impl ZoomMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FitWidth => "fit_width",
            Self::FitPage => "fit_page",
        }
    }
}

/// Maps document points onto screen pixels.
#[derive(Debug, Clone, Copy)]
pub struct Transform {
    /// Top-left of the page on screen.
    pub origin: Position,
    /// Pixels per document point.
    pub scale: f32,
    /// Page height in document points, for the y flip.
    pub page_height: f32,
}

impl Transform {
    /// Fit a page of `list`'s size inside `area`, centred, preserving aspect.
    pub fn fit(list: &DisplayList, area: Rect, zoom: f32) -> Transform {
        let (width, height) = (list.width.max(1.0) as f32, list.height.max(1.0) as f32);
        let scale = (area.width / width).min(area.height / height).max(0.01) * zoom;

        Transform {
            origin: Position::new(
                area.x + (area.width - width * scale) / 2.0,
                area.y + (area.height - height * scale) / 2.0,
            ),
            scale,
            page_height: height,
        }
    }

    /// Fit a page of `list`'s width inside `area`, preserving aspect.
    ///
    /// Horizontally centred; vertically centred when shorter than `area`,
    /// otherwise top-aligned at `area.y` so reading starts at the top.
    pub fn fit_width(list: &DisplayList, area: Rect, zoom: f32) -> Transform {
        let (width, height) = (list.width.max(1.0) as f32, list.height.max(1.0) as f32);
        let scale = (area.width / width).max(0.01) * zoom;
        let scaled_h = height * scale;
        let origin_y = if scaled_h <= area.height {
            area.y + (area.height - scaled_h) / 2.0
        } else {
            area.y
        };

        Transform {
            origin: Position::new(area.x + (area.width - width * scale) / 2.0, origin_y),
            scale,
            page_height: height,
        }
    }

    /// Compute the page transform for `mode` and vertical `scroll_y`, returning
    /// the transform alongside the maximum valid scroll offset (`0.0` when the
    /// scaled page fits inside `area.height`).
    pub fn for_mode(
        list: &DisplayList,
        area: Rect,
        zoom: f32,
        mode: ZoomMode,
        scroll_y: f32,
    ) -> (Transform, f32) {
        let mut transform = match mode {
            ZoomMode::FitWidth => Self::fit_width(list, area, zoom),
            ZoomMode::FitPage => Self::fit(list, area, zoom),
        };
        let scaled_h = list.height.max(1.0) as f32 * transform.scale;
        let max_scroll = (scaled_h - area.height).max(0.0);
        if max_scroll > 0.0 {
            transform.origin.y = area.y - scroll_y.clamp(0.0, max_scroll);
        } else {
            transform.origin.y = area.y + (area.height - scaled_h) / 2.0;
        }
        (transform, max_scroll)
    }

    /// Document point to screen position, flipping the y axis.
    pub fn point(&self, x: f64, y: f64) -> Position {
        Position::new(
            self.origin.x + x as f32 * self.scale,
            self.origin.y + (self.page_height - y as f32) * self.scale,
        )
    }

    /// The page's own rectangle on screen.
    pub fn page_rect(&self, list: &DisplayList) -> Rect {
        Rect::new(
            self.origin.x,
            self.origin.y,
            list.width as f32 * self.scale,
            list.height as f32 * self.scale,
        )
    }
}

/// The fallback style used to draw a horizontal text run. The editable page
/// uses the same style to measure the cursor positions on that run.
pub fn fit_horizontal_text(
    painter: &dyn Painter,
    text: &str,
    target: f32,
    mut style: dewey::core::TextStyle,
) -> dewey::core::TextStyle {
    let natural = painter.measure_text(text, &style).width;
    if target > 0.0 && natural > target {
        let fit = (target / natural).max(0.6);
        style.font_size = (style.font_size * fit).max(1.0);
    }
    style
}

/// The letters a ligature stands for, for a face that lacks the ligature
/// itself. Only the Latin f-ligatures, which are the ones documents actually
/// use and the ones system faces commonly omit.
fn decompose(code: u32) -> Vec<u32> {
    match char::from_u32(code) {
        Some('\u{FB00}') => vec!['f' as u32, 'f' as u32],
        Some('\u{FB01}') => vec!['f' as u32, 'i' as u32],
        Some('\u{FB02}') => vec!['f' as u32, 'l' as u32],
        Some('\u{FB03}') => vec!['f' as u32, 'f' as u32, 'i' as u32],
        Some('\u{FB04}') => vec!['f' as u32, 'f' as u32, 'l' as u32],
        _ => vec![code],
    }
}

/// Fill the document's own glyphs for one text run.
///
/// Returns false when the run cannot be drawn this way -- no embedded font
/// under that name, or codes that do not line up with the text -- so the
/// caller can fall back rather than leave a blank line.
///
/// Placement is the document's, not the font's: each glyph sits at the
/// cumulative advance the PDF recorded, so a run occupies exactly the space it
/// reserved and cannot run into the next one. That is the whole difference
/// between this and laying text out with a substitute face.
#[allow(clippy::too_many_arguments)]
fn draw_embedded_glyphs(
    painter: &mut dyn Painter,
    fonts: &crate::glyphs::FontSet,
    transform: &Transform,
    text: &str,
    x: f64,
    y: f64,
    size: f64,
    advances: &[f64],
    codes: &[u32],
    rot: f64,
    style: &dewey::core::TextStyle,
    font: &str,
    face: u32,
) -> bool {
    // A font we have no glyphs for is not one we can draw this way.
    if fonts.font_matrix(font).is_none() {
        return false;
    }
    let chars: Vec<char> = text.chars().collect();
    // Codes must line up with the text, because a glyph is chosen by code.
    if advances.len() != chars.len() || codes.len() != chars.len() {
        return false;
    }

    // A stand-in face was not drawn for this document's advances. Placing its
    // glyphs at them scatters letters inside words -- Times set to Computer
    // Modern's metrics reads as "Communi cat i on". So a stand-in is spaced by
    // its own advances, and the whole run is then scaled to the width the
    // document reserved, which keeps runs in their slots without disturbing
    // the spacing within a word.
    let substituted = fonts.is_substituted(font);

    // A stand-in is addressed by the decoded character rather than the
    // document's code. The two agree for ordinary text and part company
    // exactly where it matters: a Computer Modern document puts its "fi"
    // ligature at code 2, which Times has nothing at, so the ligature
    // vanished and "intensified" rendered as "intensied". The engine has
    // already decoded the character; use it.
    let lookup: Vec<u32> = match substituted {
        true => chars.iter().map(|glyph| *glyph as u32).collect(),
        false => codes.to_vec(),
    };

    // A stand-in may not have every character. Times New Roman, for one, has
    // no "fi" ligature, so a document that uses one lost it and "intensified"
    // rendered as "intensied". Drawing the letters the ligature stands for is
    // closer to the document than dropping them.
    let expanded: Vec<Vec<u32>> = match substituted {
        false => lookup.iter().map(|code| vec![*code]).collect(),
        true => lookup
            .iter()
            .map(|code| match fonts.own_advance(font, *code).is_some() {
                true => vec![*code],
                false => decompose(*code),
            })
            .collect(),
    };

    let mut own: Vec<f64> = Vec::new();
    if substituted {
        own = expanded
            .iter()
            .map(|codes| {
                codes
                    .iter()
                    .map(|code| fonts.own_advance(font, *code).unwrap_or(0.0) * size)
                    .sum()
            })
            .collect();
    }

    // The size the run is *drawn* at. `size` is in page units, and every
    // position here goes through the transform on its way to the surface, so a
    // mask rasterised at the unscaled size is too big for its own advances
    // whenever the page is not shown at 1:1 -- letters overlap on a page
    // zoomed out, and stand apart on one zoomed in.
    let device_size = size * transform.scale as f64;

    let (cos, sin) = (rot.cos(), rot.sin());
    let ink = [
        (style.color.r * 255.0).clamp(0.0, 255.0) as u8,
        (style.color.g * 255.0).clamp(0.0, 255.0) as u8,
        (style.color.b * 255.0).clamp(0.0, 255.0) as u8,
    ];
    let mut pen = 0.0f64;
    let mut drew = false;
    // Set where a character is deliberately not drawn rather than failed on.
    let mut handled = false;

    for (index, glyph_char) in chars.iter().enumerate() {
        // A cluster's continuation characters carry no advance and no glyph of
        // their own: the code that opened the cluster drew it.
        let is_continuation = index > 0 && advances[index] == 0.0;
        // A placeholder marks a code the document never named. The face the
        // document embedded still has the glyph, and the code finds it; a
        // stand-in face does not, and drawing its idea of U+FFFD would put a
        // black diamond where a ligature belongs.
        let unnamed = *glyph_char == char::REPLACEMENT_CHARACTER;
        if unnamed && substituted {
            // Nothing to draw, but nothing missing either: the run is handled,
            // and handing it to the painter's own font would set a run of
            // black diamonds where the document has letters we cannot name.
            handled = true;
        } else if !glyph_char.is_whitespace() && !is_continuation {
            // The document's code, not the Unicode it decodes to. A subset
            // font remaps freely: drawing by Unicode picks a neighbouring
            // glyph, which is how "LLMs" came out as "hhMs".
            let mut sub_pen = pen;
            for code in &expanded[index] {
                if let Some(raster) =
                    fonts.raster(font, face, *code, Some(*glyph_char), device_size, rot, ink)
                {
                    // The mask is placed by its own offset from the glyph origin,
                    // which is where the outline actually sits -- a letter with a
                    // descender starts above the baseline and drops below it.
                    let origin_x = x + sub_pen * cos;
                    let origin_y = y + sub_pen * sin;
                    let at = transform.point(origin_x, origin_y);
                    // The mask may hold several pixels per painter unit; it is
                    // still placed at the size the text is, so the extra
                    // pixels become detail rather than a bigger letter.
                    let rs = fonts.raster_scale() as f32;
                    let rect = Rect::new(
                        at.x + raster.left / rs,
                        at.y + raster.top / rs,
                        raster.width as f32 / rs,
                        raster.height as f32 / rs,
                    );
                    painter.draw_image(
                        rect,
                        &ImageData::new(raster.width, raster.height, &raster.pixels),
                    );
                    drew = true;
                }
                // Within an expansion the pen moves by each component's own
                // advance, scaled so the components together occupy exactly
                // the one advance the document gave the cluster: "fi" fills
                // the space f and i were written to fill.
                let natural = own.get(index).copied().unwrap_or(0.0);
                let cluster_fit = match natural > 0.0 && advances[index] > 0.0 {
                    true => advances[index] / natural,
                    false => 1.0,
                };
                sub_pen += fonts.own_advance(font, *code).unwrap_or(0.0) * size * cluster_fit;
            }
        }
        // The document says where each glyph goes, and it says so per glyph.
        //
        // A substituted run used to be laid out on the stand-in face's own
        // widths, scaled by one ratio for the whole run. That ratio is the
        // run's total width over the stand-in's total width, and it is only
        // meaningful when every character in the run is off by about the same
        // amount. A line of dot leaders is not: one thesis page sets
        // "Author . . . . . ." as a single run of 134 characters, of which six
        // are letters and the rest are periods, and the stand-in's period is
        // much wider than the document's. The ratio came out at 0.54, the
        // dots got it because they outvoted everything, and the word was
        // drawn at 54% spacing -- six letters piled into an unreadable blot.
        pen += advances[index];
    }
    drew || handled
}

/// A decoded image the canvas can draw, keyed by the resource name an
/// [`RenderOp::Image`] refers to.
pub struct Texture {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Resample a texture through the transform that placed it, or `None` when
/// that transform is an ordinary upright scaling.
///
/// A PDF image is painted into the *unit square* under the current transform,
/// which is free to turn it, mirror it or shear it. The op carries a bounding
/// box, which keeps none of that on its own: one eBook places a photograph
/// with a quarter turn and a mirror, and drawn from the box alone it came out
/// lying on its side and stretched to fill a shape it was never meant to fill.
///
/// Rather than special-case turns and flips, every placement that is not
/// upright is resampled by walking the output and asking where each pixel came
/// from. That is one routine for mirrors, quarter turns and shears alike, and
/// the arithmetic is the same in each -- which is the reason to do it this way
/// rather than enumerate the cases and get one of the signs backwards.
fn placed(rgba: &[u8], src_w: u32, src_h: u32, mat: [f64; 4]) -> Option<(u32, u32, Vec<u8>)> {
    let [a, b, c, d] = mat;
    let scale = a.abs().max(b.abs()).max(c.abs()).max(d.abs());
    if scale <= f64::EPSILON {
        return None;
    }
    // Upright: the axes are unmixed and neither is reflected, which is what
    // drawing straight into the box already does.
    if b.abs() <= scale * 0.02 && c.abs() <= scale * 0.02 && a > 0.0 && d > 0.0 {
        return None;
    }
    let det = a * d - b * c;
    if det.abs() <= f64::EPSILON {
        return None;
    }
    if src_w == 0 || src_h == 0 || rgba.len() < (src_w as usize * src_h as usize * 4) {
        return None;
    }

    // The box the placed image occupies, in the same units as the matrix.
    let xs = [0.0, a, c, a + c];
    let ys = [0.0, b, d, b + d];
    let min_x = xs.iter().cloned().fold(f64::INFINITY, f64::min);
    let min_y = ys.iter().cloned().fold(f64::INFINITY, f64::min);
    let box_w = xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - min_x;
    let box_h = ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max) - min_y;
    if !(box_w > 0.0 && box_h > 0.0) {
        return None;
    }

    // Keep roughly the source's pixel count, shaped to the box: enough detail
    // to lose nothing, few enough not to grow a picture that has to be sampled
    // straight back down.
    let budget = (src_w as f64 * src_h as f64).min(4_000_000.0);
    let k = (budget / (box_w * box_h)).sqrt();
    let out_w = ((box_w * k).round() as u32).clamp(1, 4096);
    let out_h = ((box_h * k).round() as u32).clamp(1, 4096);

    let mut out = vec![0u8; out_w as usize * out_h as usize * 4];
    for oy in 0..out_h {
        // Output rows run down the screen; the box's y runs up, as the matrix
        // does, so the row is read from the far end.
        let py = min_y + box_h * (1.0 - (oy as f64 + 0.5) / out_h as f64);
        for ox in 0..out_w {
            let px = min_x + box_w * (ox as f64 + 0.5) / out_w as f64;
            // Where in the unit square that lands.
            let s = (d * px - c * py) / det;
            let t = (a * py - b * px) / det;
            if !(0.0..1.0).contains(&s) || !(0.0..1.0).contains(&t) {
                continue;
            }
            // A sample row counts from the top of the image, and the unit
            // square counts from the bottom, so `t` is read the other way.
            let sx = ((s * src_w as f64) as u32).min(src_w - 1);
            let sy = (((1.0 - t) * src_h as f64) as u32).min(src_h - 1);
            let from = (sy as usize * src_w as usize + sx as usize) * 4;
            let to = (oy as usize * out_w as usize + ox as usize) * 4;
            out[to..to + 4].copy_from_slice(&rgba[from..from + 4]);
        }
    }
    Some((out_w, out_h, out))
}

/// Clear an image's alpha outside the clip shapes in force, or `None` when
/// there are none.
///
/// `Painter` clips to a rectangle, so a clip that is not one has always been
/// applied as its bounding box. For a fill that is survivable -- the shape is
/// usually the thing being filled. For an image it is not: one brochure cover
/// frames five photographs in hexagons, and each came out as a full rectangle
/// with a hexagon drawn on top of it.
///
/// A point is inside when it is inside *every* shape, since nested clips
/// intersect. Each is tested by the even-odd rule, which is what a clip path
/// without an explicit winding uses and what the ops carry.
fn cut_to_shapes(
    rgba: &[u8],
    width: u32,
    height: u32,
    rect: Rect,
    shapes: &[Vec<Vec<Position>>],
) -> Option<Vec<u8>> {
    if shapes.is_empty() || width == 0 || height == 0 || rect.width <= 0.0 || rect.height <= 0.0 {
        return None;
    }
    // Precompute bounding boxes per shape and per contour so multi-glyph text
    // clipping paths reject pixels outside a glyph in four comparisons instead
    // of walking every contour vertex per pixel.
    let bounds_of = |poly: &[Position]| -> [f32; 4] {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for p in poly {
            x0 = x0.min(p.x);
            y0 = y0.min(p.y);
            x1 = x1.max(p.x);
            y1 = y1.max(p.y);
        }
        [x0, y0, x1, y1]
    };
    type IndexedShape<'a> = ([f32; 4], Vec<(&'a [Position], [f32; 4])>);
    let indexed: Vec<IndexedShape<'_>> = shapes
        .iter()
        .map(|shape| {
            let mut sb = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
            let contours: Vec<(&[Position], [f32; 4])> = shape
                .iter()
                .filter(|poly| poly.len() >= 3)
                .map(|poly| {
                    let cb = bounds_of(poly);
                    sb[0] = sb[0].min(cb[0]);
                    sb[1] = sb[1].min(cb[1]);
                    sb[2] = sb[2].max(cb[2]);
                    sb[3] = sb[3].max(cb[3]);
                    (poly.as_slice(), cb)
                })
                .collect();
            (sb, contours)
        })
        .collect();

    // One shape, all of its subpaths together, by the even-odd rule.
    let inside = |shape: &IndexedShape<'_>, x: f32, y: f32| -> bool {
        let sb = shape.0;
        if x < sb[0] || x > sb[2] || y < sb[1] || y > sb[3] {
            return false;
        }
        let mut hit = false;
        for &(poly, cb) in &shape.1 {
            if y < cb[1] || y > cb[3] || x > cb[2] {
                continue;
            }
            for i in 0..poly.len() {
                let a = poly[i];
                let b = poly[(i + 1) % poly.len()];
                if (a.y > y) != (b.y > y) {
                    let t = (y - a.y) / (b.y - a.y);
                    if x < a.x + t * (b.x - a.x) {
                        hit = !hit;
                    }
                }
            }
        }
        hit
    };
    // One sample at the middle of the pixel, so an edge landing on a boundary
    // does not decide the whole row.
    //
    // Sixteen samples a pixel were tried, to soften the hard edge this leaves
    // on a small rotated shape. They changed the four pages that motivated
    // them by *nothing at all*, and made two corpus shards slow enough to
    // stall, because this is O(pixels x shapes x vertices) and a page can
    // carry a fifty-vertex clip over a full-page picture. Correct-looking and
    // measurably useless is the shape of change this repository declines.
    let mut out = rgba.to_vec();
    for row in 0..height {
        let y = rect.y + rect.height * (row as f32 + 0.5) / height as f32;
        for col in 0..width {
            let x = rect.x + rect.width * (col as f32 + 0.5) / width as f32;
            if !indexed.iter().all(|shape| inside(shape, x, y)) {
                out[(row as usize * width as usize + col as usize) * 4 + 3] = 0;
            }
        }
    }
    Some(out)
}

/// The overlap of two rectangles, empty where they do not meet.
///
/// An empty result is a zero-sized rectangle rather than an absent one: a clip
/// that meets nothing must still be pushed, so the Restore that matches it
/// finds something to pop.
fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

/// Apply an image op's constant alpha and, for a stencil, its colour.
///
/// `None` rather than a clone is the point: almost every image on almost every
/// page is an opaque picture, and a page of photographs would otherwise copy
/// every one of them per frame to multiply by 1.
///
/// A `tint` marks an `/ImageMask`, whose texture carries coverage in its alpha
/// and nothing meaningful in its colour. The colour is the fill colour that was
/// in force where the mask was drawn, and it arrives on the op because the same
/// stencil can be painted twice on one page in two colours.
fn recolour(rgba: &[u8], alpha: f64, tint: Option<[f64; 4]>) -> Option<Vec<u8>> {
    if alpha >= 1.0 && tint.is_none() {
        return None;
    }
    let alpha = alpha.clamp(0.0, 1.0);
    let channel = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut out = rgba.to_vec();
    for pixel in out.as_chunks_mut::<4>().0 {
        let mut coverage = pixel[3] as f64 * alpha;
        if let Some(tint) = tint {
            pixel[0] = channel(tint[0]);
            pixel[1] = channel(tint[1]);
            pixel[2] = channel(tint[2]);
            coverage *= tint[3].clamp(0.0, 1.0);
        }
        pixel[3] = coverage.round() as u8;
    }
    Some(out)
}

/// Compute sorted horizontal interior intervals on scanline `y` for `polys`.
fn scan_row_intervals(
    polys: &[Vec<Position>],
    y: f32,
    even_odd: bool,
    crossings: &mut Vec<(f32, i32)>,
    out: &mut Vec<(f32, f32)>,
) {
    crossings.clear();
    out.clear();
    for poly in polys {
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            if (a.y <= y) == (b.y <= y) {
                continue;
            }
            let t = (y - a.y) / (b.y - a.y);
            crossings.push((a.x + t * (b.x - a.x), if b.y > a.y { 1 } else { -1 }));
        }
    }
    if crossings.len() < 2 {
        return;
    }
    crossings.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut winding = 0;
    for k in 0..crossings.len() - 1 {
        winding += crossings[k].1;
        // After k+1 crossings, an even-odd path is inside on the odd ones.
        let inside = if even_odd { k % 2 == 0 } else { winding != 0 };
        if !inside {
            continue;
        }
        let (x0, x1) = (crossings[k].0, crossings[k + 1].0);
        if x1 > x0 {
            if let Some(last) = out.last_mut()
                && x0 <= last.1
            {
                last.1 = last.1.max(x1);
            } else {
                out.push((x0, x1));
            }
        }
    }
}

/// Intersect two sorted lists of disjoint horizontal intervals.
fn intersect_intervals(a: &[(f32, f32)], b: &[(f32, f32)], out: &mut Vec<(f32, f32)>) {
    out.clear();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let x0 = a[i].0.max(b[j].0);
        let x1 = a[i].1.min(b[j].1);
        if x1 > x0 {
            out.push((x0, x1));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
}

/// Fill a path of several subpaths, honouring its winding rule.
///
/// The painter fills one polygon at a time, so filling each subpath in turn is
/// what this did -- and that paints a hole solid. A table border is two rounded
/// rectangles a fraction of a point apart with an even-odd rule between them;
/// filled separately it becomes a filled block, which is how one product guide
/// grew dark panels down its entire right-hand column where every other reader
/// draws hairlines.
///
/// Scanning the shape into horizontal spans costs a rectangle per row and is
/// exact for either rule. It gives up vertical antialiasing, which is why only
/// paths that can actually enclose a hole come here.
fn fill_winding(painter: &mut dyn Painter, polys: &[Vec<Position>], even_odd: bool, paint: Color) {
    let (mut top, mut bottom) = (f32::MAX, f32::MIN);
    for poly in polys {
        for p in poly {
            top = top.min(p.y);
            bottom = bottom.max(p.y);
        }
    }
    // Spelled with `is_finite` on both bounds rather than a negated `>`: a
    // NaN coordinate has to bail here, and `bottom <= top` alone would let it
    // through into a row count of NaN.
    if !top.is_finite() || !bottom.is_finite() || bottom <= top {
        return;
    }
    // Taller than this and a row at a time is the wrong trade: fall back to
    // the old behaviour rather than emit tens of thousands of rectangles.
    const MAX_ROWS: usize = 8192;
    let rows = (bottom - top).ceil() as usize;
    if rows == 0 || rows > MAX_ROWS {
        for poly in polys {
            painter.fill_path(poly, paint);
        }
        return;
    }
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    let mut spans: Vec<(f32, f32)> = Vec::new();
    for row in 0..rows {
        // Sample at the middle of the row, so an edge landing exactly on a
        // boundary does not count twice.
        let y = top + row as f32 + 0.5;
        scan_row_intervals(polys, y, even_odd, &mut crossings, &mut spans);
        for &(x0, x1) in &spans {
            painter.fill_rect(Rect::new(x0, y - 0.5, x1 - x0, 1.0), paint, 0.0);
        }
    }
}

/// Fill a path clipped to one or more non-rectangular clip shapes (such as
/// glyph outlines from `Tr` 4–7 or concave soft-mask regions).
fn fill_clipped(
    painter: &mut dyn Painter,
    polys: &[Vec<Position>],
    even_odd: bool,
    shapes: &[Vec<Vec<Position>>],
    clip_rect: Rect,
    paint: Color,
) {
    let (mut top, mut bottom) = (f32::MAX, f32::MIN);
    for poly in polys {
        for p in poly {
            top = top.min(p.y);
            bottom = bottom.max(p.y);
        }
    }
    if !top.is_finite() || !bottom.is_finite() || bottom <= top {
        return;
    }
    // Clamp scanlines to the active rectangular clip so a full-page gradient
    // or fill clipped to a small headline only scans the headline's rows.
    let clip_top = clip_rect.y;
    let clip_bottom = clip_rect.y + clip_rect.height;
    let clip_left = clip_rect.x;
    let clip_right = clip_rect.x + clip_rect.width;
    let scan_top = top.max(clip_top).floor();
    let scan_bottom = bottom.min(clip_bottom).ceil();
    if scan_bottom <= scan_top {
        return;
    }
    const MAX_ROWS: usize = 8192;
    let rows = (scan_bottom - scan_top) as usize;
    if rows == 0 || rows > MAX_ROWS {
        fill_winding(painter, polys, even_odd, paint);
        return;
    }
    let mut crossings: Vec<(f32, i32)> = Vec::new();
    let mut spans: Vec<(f32, f32)> = Vec::new();
    let mut mask_spans: Vec<(f32, f32)> = Vec::new();
    let mut next_spans: Vec<(f32, f32)> = Vec::new();
    for row in 0..rows {
        let y = scan_top + row as f32 + 0.5;
        scan_row_intervals(polys, y, even_odd, &mut crossings, &mut spans);
        if spans.is_empty() {
            continue;
        }
        for shape in shapes {
            scan_row_intervals(shape, y, true, &mut crossings, &mut mask_spans);
            if mask_spans.is_empty() {
                spans.clear();
                break;
            }
            intersect_intervals(&spans, &mask_spans, &mut next_spans);
            std::mem::swap(&mut spans, &mut next_spans);
            if spans.is_empty() {
                break;
            }
        }
        for &(x0, x1) in &spans {
            let x0 = x0.max(clip_left);
            let x1 = x1.min(clip_right);
            if x1 > x0 {
                painter.fill_rect(Rect::new(x0, y - 0.5, x1 - x0, 1.0), paint, 0.0);
            }
        }
    }
}

/// Clip a screen-space stroke polyline against all active non-rectangular clip
/// shapes so strokes honour `Tr` 4–7 text clips and polygon clip paths.
fn clip_stroke_to_shapes(points: &[Position], shapes: &[Vec<Vec<Position>>]) -> Vec<Vec<Position>> {
    let mut pieces: Vec<Vec<[f64; 2]>> =
        vec![points.iter().map(|p| [p.x as f64, p.y as f64]).collect()];
    for shape in shapes {
        let shape_f64: Vec<Vec<[f64; 2]>> = shape
            .iter()
            .map(|poly| poly.iter().map(|p| [p.x as f64, p.y as f64]).collect())
            .collect();
        let mut next = Vec::new();
        for piece in &pieces {
            next.extend(irondocuments::shading::clip_polyline_to_shape(
                piece, &shape_f64,
            ));
        }
        pieces = next;
        if pieces.is_empty() {
            break;
        }
    }
    pieces
        .into_iter()
        .map(|piece| {
            piece
                .into_iter()
                .map(|p| Position::new(p[0] as f32, p[1] as f32))
                .collect()
        })
        .collect()
}

/// Paint one page.
///
/// `textures` resolves `RenderOp::Image` names. An image with no matching
/// texture is drawn as an outline rather than skipped: a missing figure should
/// leave a visible hole, because silently omitting content from a document a
/// person is reading is the worst available outcome.
pub fn paint_page(
    painter: &mut dyn Painter,
    list: &DisplayList,
    transform: Transform,
    textures: &[Texture],
    fonts: &crate::glyphs::FontSet,
) {
    paint_page_in(
        painter,
        list,
        transform,
        textures,
        fonts,
        transform.page_rect(list),
    );
}

/// Paint only where the page is visible within its document viewport.
pub fn paint_page_in(
    painter: &mut dyn Painter,
    list: &DisplayList,
    transform: Transform,
    textures: &[Texture],
    fonts: &crate::glyphs::FontSet,
    viewport: Rect,
) {
    paint_page_ops_in(
        painter, list, transform, textures, fonts, viewport, &list.ops,
    );
}

/// Paint a page whose operations can be borrowed from more than one buffer.
pub fn paint_page_ops_in<'a>(
    painter: &mut dyn Painter,
    list: &DisplayList,
    transform: Transform,
    textures: &[Texture],
    fonts: &crate::glyphs::FontSet,
    viewport: Rect,
    ops: impl IntoIterator<Item = &'a RenderOp>,
) {
    let Some(page) = transform.page_rect(list).intersection(&viewport) else {
        return;
    };
    painter.fill_rect(page, Color::WHITE, 0.0);
    painter.push_clip(page);

    // The engine emits Save/Restore/Clip around nested state. A clip belongs to
    // the graphics state that narrowed it: `q` remembers the clip in force, `W
    // n` narrows it, and `Q` puts back what `q` remembered -- however many
    // clips were added in between, including none.
    //
    // Popping one clip per Restore instead, as this did, goes wrong in both
    // directions at once. A Restore with no clip of its own releases an
    // enclosing one early, and artwork the document clipped away is drawn on
    // top of the page; a state that clipped twice releases only one, and
    // artwork that should be visible is cut. One assembly manual showed both
    // in the same picture: safety labels stacked down the middle of a parts
    // diagram, each missing its first letter.
    //
    // The saved levels are a stack rather than a count so an unbalanced
    // Restore -- which a damaged file can produce -- still cannot pop the page
    // clip and let drawing escape onto the rest of the UI.
    let mut clip_depth = 0usize;
    let mut saved_clips: Vec<usize> = Vec::new();
    // The rectangle actually in force at each level, page clip first.
    //
    // A display list's clips are absolute device rectangles, each the box of
    // one `W n` or one form's `/BBox`, so a nested one has to be *intersected*
    // with what is already in force rather than pushed as it stands. Pushed as
    // it stands it can widen the clip around it: a tiling pattern is confined
    // by the shape it fills and each tile then re-clips to its own box, which
    // for every tile but the first lies outside that shape. One cover drew
    // nine copies of the same photograph across the page, over its own title,
    // because the second tile's box replaced the fill's.
    let mut clips: Vec<Rect> = vec![page];
    // The clip *shapes* in force, in screen space, for the levels that have
    // one. `Painter` clips to a rectangle, so a `W n` around a hexagon has
    // always been applied as the hexagon's box -- which is why five
    // photographs on one brochure cover spilled out of their frames and filled
    // the squares around them instead. A fill can at least be scanned into
    // spans; an image cannot, so its pixels are masked by the shape instead.
    let mut clip_shapes: Vec<Vec<Vec<Vec<Position>>>> = vec![Vec::new()];

    for op in ops {
        match op {
            RenderOp::Fill {
                subpaths,
                color,
                even_odd,
            } => {
                let paint = to_color(*color);
                let polys: Vec<Vec<Position>> = subpaths
                    .iter()
                    .map(|sp| to_points(sp, &transform))
                    .filter(|p| p.len() >= 3)
                    .collect();
                let shapes = clip_shapes.last().map(Vec::as_slice).unwrap_or(&[]);
                if !shapes.is_empty() {
                    let clip_rect = clips.last().copied().unwrap_or(page);
                    fill_clipped(painter, &polys, *even_odd, shapes, clip_rect, paint);
                } else if polys.len() < 2 {
                    // One subpath cannot enclose a hole, so the common case stays
                    // on the painter's own fill and keeps its antialiasing.
                    for points in &polys {
                        painter.fill_path(points, paint);
                    }
                } else {
                    fill_winding(painter, &polys, *even_odd, paint);
                }
            }
            RenderOp::Stroke {
                subpaths,
                color,
                width,
            } => {
                let paint = to_color(*color);
                // A hairline is width 0 in the document and must stay visible
                // however far the page is zoomed out.
                let stroke = (*width as f32 * transform.scale).max(0.75);
                let shapes = clip_shapes.last().map(Vec::as_slice).unwrap_or(&[]);
                for subpath in subpaths {
                    let points = to_points(subpath, &transform);
                    if points.len() < 2 {
                        continue;
                    }
                    if shapes.is_empty() {
                        painter.stroke_path(&points, paint, stroke);
                    } else {
                        for piece in clip_stroke_to_shapes(&points, shapes) {
                            if piece.len() >= 2 {
                                painter.stroke_path(&piece, paint, stroke);
                            }
                        }
                    }
                }
            }
            RenderOp::Text {
                text,
                x,
                y,
                size,
                width,
                advances,
                codes,
                measured,
                rot,
                color,
                font,
                face,
            } => {
                if text.trim().is_empty() {
                    continue;
                }
                let style = dewey::core::TextStyle {
                    font_size: (*size as f32 * transform.scale).max(1.0),
                    color: to_color(*color),
                    ..Default::default()
                };

                // Draw the document's own glyphs where they exist. Filling
                // the outlines the file carries is what PDF.js and Okular do,
                // and it is the only way the page matches: a substituted font
                // has different advances, so runs either collide or have to be
                // squeezed to fit.
                if draw_embedded_glyphs(
                    painter, fonts, &transform, text, *x, *y, *size, advances, codes, *rot, &style,
                    font, *face,
                ) {
                    continue;
                }

                // No embedded font -- a non-PDF format laid out by the
                // typesetter, or a PDF that references fonts without embedding
                // them. Lay the run out with the painter's own font and fit it
                // to the width the document reserved, so at least runs keep
                // their slots and do not overlap.
                if *rot == 0.0 {
                    let style =
                        fit_horizontal_text(painter, text, *width as f32 * transform.scale, style);
                    let at = transform.point(*x, *y);
                    painter.text(Position::new(at.x, at.y - style.font_size), text, &style);
                    continue;
                }

                // Rotated text with no glyphs to fill: walk the baseline so an
                // arXiv stamp meant for the margin is not drawn across the body.
                let chars: Vec<char> = text.chars().collect();
                let from_pdf = !*measured && advances.len() == chars.len();
                let (dx, dy) = (rot.cos(), rot.sin());
                let mut pen = 0.0f64;
                let mut buf = [0u8; 4];
                for (index, glyph) in chars.iter().enumerate() {
                    let encoded = glyph.encode_utf8(&mut buf);
                    if !glyph.is_whitespace() {
                        let at = transform.point(x + pen * dx, y + pen * dy);
                        painter.text(Position::new(at.x, at.y - style.font_size), encoded, &style);
                    }
                    pen += match from_pdf {
                        true => advances[index],
                        false => {
                            let measured = painter.measure_text(encoded, &style).width as f64;
                            measured / transform.scale.max(f32::EPSILON) as f64
                        }
                    };
                }
            }
            RenderOp::Image {
                x,
                y,
                w,
                h,
                name,
                alpha,
                tint,
                mat,
            } => {
                // y + h because the op's origin is the image's bottom-left and
                // the screen rect is anchored at its top-left.
                let top_left = transform.point(*x, *y + *h);
                let rect = Rect::new(
                    top_left.x,
                    top_left.y,
                    *w as f32 * transform.scale,
                    *h as f32 * transform.scale,
                );
                match textures.iter().find(|texture| texture.name == *name) {
                    Some(texture) => {
                        // `Painter::draw_image` takes no opacity, no tint and
                        // no transform, so all three are folded into the
                        // pixels. Every host composites straight alpha, so
                        // scaling the alpha channel is the whole of `ca` for
                        // an image; a stencil additionally takes its colour
                        // here, because the texture only carried its coverage;
                        // and a placement that is not upright is resampled
                        // through its own matrix. Each copy is made only when
                        // the document asked for one.
                        let recoloured = recolour(&texture.rgba, *alpha, *tint);
                        let pixels = recoloured.as_deref().unwrap_or(&texture.rgba);
                        let turned =
                            mat.and_then(|m| placed(pixels, texture.width, texture.height, m));
                        let (iw, ih, pixels) = match &turned {
                            Some((w, h, bytes)) => (*w, *h, bytes.as_slice()),
                            None => (texture.width, texture.height, pixels),
                        };
                        let shapes = clip_shapes.last().map(Vec::as_slice).unwrap_or(&[]);
                        let cut = cut_to_shapes(pixels, iw, ih, rect, shapes);
                        let pixels = cut.as_deref().unwrap_or(pixels);
                        painter.draw_image(rect, &ImageData::new(iw, ih, pixels))
                    }
                    None => painter.stroke_rect(rect, Color::GRAY, 1.0, 0.0),
                }
            }
            RenderOp::Save => saved_clips.push(clip_depth),
            RenderOp::Restore => {
                // Back to the clip this state was entered with. An unmatched
                // Restore goes back to the page clip and no further.
                // Back to the clip this state was entered with. An unmatched
                // Restore goes back to the page clip and no further.
                let level = saved_clips.pop().unwrap_or(0);
                while clip_depth > level {
                    clip_depth -= 1;
                    painter.pop_clip();
                    clips.pop();
                    clip_shapes.pop();
                }
            }
            RenderOp::Clip { rect, subpaths } => {
                let top_left = transform.point(rect[0], rect[3]);
                let bottom_right = transform.point(rect[2], rect[1]);
                let wanted = Rect::new(
                    top_left.x,
                    top_left.y,
                    (bottom_right.x - top_left.x).abs(),
                    (bottom_right.y - top_left.y).abs(),
                );
                let narrowed = intersect(clips.last().copied().unwrap_or(page), wanted);
                painter.push_clip(narrowed);
                clips.push(narrowed);
                // One clip path is one region, however many subpaths draw it:
                // a ring is two circles and a point between them is *outside*.
                // Treating each subpath as a region of its own and demanding a
                // point be inside all of them empties every clip that is drawn
                // with more than one, which on one brochure erased the page.
                //
                // Only a path that is *actually a rectangle* is described by
                // its bounding box. The test used to be "more than five
                // points", which is not the same thing: a trapezoid has four
                // corners and is nothing like the box around it. One catalogue
                // page clips both a photograph and a gradient to a wedge that
                // is tall at one edge of the page and three points tall at the
                // other, and the box let the whole of both through.
                let mut shapes = clip_shapes.last().cloned().unwrap_or_default();
                let single_rect = subpaths.len() == 1 && is_rectangle(&subpaths[0]);
                if !subpaths.is_empty() && !single_rect {
                    let valid: Vec<Vec<Position>> = subpaths
                        .iter()
                        .filter(|sp| sp.len() >= 3)
                        .map(|sp| sp.iter().map(|p| transform.point(p[0], p[1])).collect())
                        .collect();
                    if !valid.is_empty() {
                        shapes.push(valid);
                    }
                }
                clip_shapes.push(shapes);
                clip_depth += 1;
            }
        }
    }

    // Balance whatever the list left open, then the page clip itself.
    for _ in 0..clip_depth {
        painter.pop_clip();
    }
    painter.pop_clip();
}

/// A [`Painter`] that records what it was asked to draw instead of drawing it.
///
/// The browser has no `Painter` of ours to hand pixels to — the drawing surface
/// lives in JavaScript. So the wasm build paints through this, ships the
/// recording across as JSON, and a few lines of canvas code replay it. The
/// point is that [`paint_page`] is unchanged: mobile and desktop run the *same*
/// page-painting code, and only the last step differs.
///
/// It is deliberately native-compatible so it can be tested without a browser.
#[derive(Debug)]
pub struct RecordingPainter {
    ops: Vec<String>,
    clip_depth: usize,
    /// Device pixels per painter unit on the host, so an image is sampled
    /// down to the resolution the screen can actually show.
    raster_scale: f32,
    /// Content keys already sent in this recording, so a repeated glyph costs
    /// a key rather than its pixels again.
    images: std::collections::HashSet<String>,
}

impl Default for RecordingPainter {
    fn default() -> RecordingPainter {
        RecordingPainter {
            ops: Vec::new(),
            clip_depth: 0,
            // One device pixel per painter unit until the host says otherwise.
            raster_scale: 1.0,
            images: std::collections::HashSet::new(),
        }
    }
}

/// The largest image sent inline, after sampling to its drawn size.
///
/// Generous, because the sampling above bounds an image by where it is drawn
/// and the page is bounded by the window: a full-page picture on a large
/// screen is a few megabytes once, and a key thereafter. Anything past this is
/// left to the host, which draws its frame.
const MAX_INLINE_IMAGE_BYTES: usize = 6 * 1024 * 1024;

/// Sample an image down to the size it is drawn at, if that is meaningfully
/// smaller than the image itself.
///
/// A box filter over the source pixels covered by each destination pixel:
/// slower than picking one of them and far better looking, which matters
/// because the alternative -- letting the host scale it -- is what we are
/// avoiding by not sending it at full size in the first place.
pub fn sample_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    want_w: u32,
    want_h: u32,
) -> Option<Vec<u8>> {
    if want_w == 0 || want_h == 0 || src_w == 0 || src_h == 0 {
        return None;
    }
    if src.len() < src_w as usize * src_h as usize * 4 {
        return None;
    }
    let mut out = vec![0u8; want_w as usize * want_h as usize * 4];
    for y in 0..want_h {
        let y0 = (y as usize * src_h as usize) / want_h as usize;
        let y1 = (((y + 1) as usize * src_h as usize) / want_h as usize).max(y0 + 1);
        for x in 0..want_w {
            let x0 = (x as usize * src_w as usize) / want_w as usize;
            let x1 = (((x + 1) as usize * src_w as usize) / want_w as usize).max(x0 + 1);
            let mut sum = [0u32; 4];
            let mut n = 0u32;
            for sy in y0..y1.min(src_h as usize) {
                let row = sy * src_w as usize;
                for sx in x0..x1.min(src_w as usize) {
                    let at = (row + sx) * 4;
                    for (channel, total) in sum.iter_mut().enumerate() {
                        *total += src[at + channel] as u32;
                    }
                    n += 1;
                }
            }
            if n == 0 {
                continue;
            }
            let at = (y as usize * want_w as usize + x as usize) * 4;
            for (channel, total) in sum.iter().enumerate() {
                out[at + channel] = (total / n) as u8;
            }
        }
    }
    Some(out)
}

fn fit_to_draw(
    image: &ImageData<'_>,
    rect: Rect,
    raster_scale: f32,
) -> Option<(u32, u32, Vec<u8>)> {
    let (src_w, src_h) = (image.width, image.height);
    if src_w == 0 || src_h == 0 {
        return None;
    }
    // Never an enlargement.
    let want_w = ((rect.width.abs() * raster_scale).ceil().max(1.0) as u32).min(src_w);
    let want_h = ((rect.height.abs() * raster_scale).ceil().max(1.0) as u32).min(src_h);

    // Whatever size is chosen has to fit the inline bound. It did not before,
    // and the consequence was not a bigger picture -- it was no picture: an
    // image over the bound is sent with neither pixels nor a key, to be
    // resolved by the host, and only the browser resolves one. On both mobile
    // shells a full-page background photograph was simply absent, which on a
    // page whose content *is* that photograph is the whole page. Sampling one
    // step further is the difference between a slightly soft picture and none.
    const CAP: u64 = (MAX_INLINE_IMAGE_BYTES / 4) as u64;
    let (want_w, want_h) = match want_w as u64 * want_h as u64 > CAP {
        true => {
            let k = (CAP as f64 / (want_w as f64 * want_h as f64)).sqrt();
            (
                ((want_w as f64 * k) as u32).max(1),
                ((want_h as f64 * k) as u32).max(1),
            )
        }
        false => (want_w, want_h),
    };
    if (want_w, want_h) == (src_w, src_h) {
        return None;
    }
    // Not for a saving too small to pay for the work -- but only while the
    // source is inside the bound already. The threshold was once four times
    // the pixels, which sounds harmless and is not: a full-page scan drawn at
    // nine hundred pixels wide is only 3.6 times its drawn size, so it was
    // sent whole and vanished. Anything past a half again is worth sampling.
    if (src_w as u64 * src_h as u64) <= CAP
        && (src_w as u64 * src_h as u64) * 2 <= (want_w as u64 * want_h as u64) * 3
    {
        return None;
    }
    let out = sample_rgba(image.pixels, src_w, src_h, want_w, want_h)?;
    Some((want_w, want_h, out))
}

/// A short content hash, so identical pixels are sent once.
/// A short key standing for these pixels, so the host decodes them once.
///
/// A glyph mask is a few hundred bytes and is hashed whole. A page image is
/// megabytes, and hashing it whole costs about twenty milliseconds -- on every
/// frame, since a recording is rebuilt each time and the key is how the
/// painter knows the host already has the picture. That is a fifth of a
/// scroll's budget spent proving something we already knew.
///
/// So a large buffer is hashed by its length together with its head, its tail
/// and a stride through the middle. This is cache identity, not integrity:
/// the cost of a collision is a stale picture, not a wrong document, and the
/// same length with matching head, tail and sample is not something two
/// different renderings of a page produce by accident.
fn content_key(pixels: &[u8]) -> String {
    const WHOLE: usize = 64 * 1024;
    if pixels.len() <= WHOLE {
        let digest = irondocuments::adf::sha256::sha256(pixels);
        return irondocuments::adf::sha256::hex(&digest[..8]);
    }
    let mut probe: Vec<u8> = Vec::with_capacity(48 * 1024);
    probe.extend_from_slice(&(pixels.len() as u64).to_le_bytes());
    probe.extend_from_slice(&pixels[..8 * 1024]);
    probe.extend_from_slice(&pixels[pixels.len() - 8 * 1024..]);
    // An odd stride so a run of identical rows cannot align with it.
    let stride = (pixels.len() / 16_384).max(1) | 1;
    let mut at = 0usize;
    while at < pixels.len() {
        probe.push(pixels[at]);
        at += stride;
    }
    let digest = irondocuments::adf::sha256::sha256(&probe);
    irondocuments::adf::sha256::hex(&digest[..8])
}

impl RecordingPainter {
    pub fn new() -> RecordingPainter {
        RecordingPainter::default()
    }

    /// A recording that assumes the host already holds these masks.
    ///
    /// A fresh recording is built for every frame, so without this the same
    /// few hundred masks are inlined again on every scroll and zoom -- a third
    /// of a megabyte per redraw for a page the host has already decoded and
    /// cached by key.
    pub fn with_known_images(known: std::collections::HashSet<String>) -> RecordingPainter {
        RecordingPainter {
            images: known,
            ..RecordingPainter::default()
        }
    }

    /// How many device pixels the host paints per painter unit.
    ///
    /// Images are sampled to that resolution rather than sent whole; a host
    /// that never says defaults to one, which is the safe assumption.
    pub fn with_raster_scale(mut self, scale: f32) -> RecordingPainter {
        self.raster_scale = scale.clamp(0.25, 4.0);
        self
    }

    /// The masks the host holds after this recording.
    pub fn image_keys(self) -> std::collections::HashSet<String> {
        self.images
    }

    /// The recording, as a JSON array.
    pub fn to_json(&self) -> String {
        format!("[{}]", self.ops.join(","))
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Clip pushes still outstanding — a balance check for the replayer.
    pub fn open_clips(&self) -> usize {
        self.clip_depth
    }

    fn push(&mut self, op: String) {
        self.ops.push(op);
    }
}

fn css_color(color: Color) -> String {
    format!(
        "rgba({},{},{},{})",
        (color.r * 255.0) as u8,
        (color.g * 255.0) as u8,
        (color.b * 255.0) as u8,
        color.a
    )
}

fn points_json(points: &[Position]) -> String {
    let pairs: Vec<String> = points
        .iter()
        .map(|point| format!("[{:.2},{:.2}]", point.x, point.y))
        .collect();
    format!("[{}]", pairs.join(","))
}

/// JSON-escape a string. Only the characters JSON actually forbids.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Control characters must be escaped or the JSON is invalid, and a
            // document is exactly the kind of input that contains them.
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

impl Painter for RecordingPainter {
    fn fill_rect(&mut self, rect: Rect, color: Color, corner_radius: f32) {
        self.push(format!(
            r#"{{"op":"fill_rect","x":{:.2},"y":{:.2},"w":{:.2},"h":{:.2},"color":"{}","r":{:.2}}}"#,
            rect.x,
            rect.y,
            rect.width,
            rect.height,
            css_color(color),
            corner_radius
        ));
    }

    fn stroke_rect(&mut self, rect: Rect, color: Color, width: f32, _corner_radius: f32) {
        self.push(format!(
            r#"{{"op":"stroke_rect","x":{:.2},"y":{:.2},"w":{:.2},"h":{:.2},"color":"{}","width":{:.2}}}"#,
            rect.x, rect.y, rect.width, rect.height, css_color(color), width
        ));
    }

    fn fill_circle(&mut self, center: Position, radius: f32, color: Color) {
        self.push(format!(
            r#"{{"op":"fill_circle","x":{:.2},"y":{:.2},"r":{:.2},"color":"{}"}}"#,
            center.x,
            center.y,
            radius,
            css_color(color)
        ));
    }

    fn stroke_circle(&mut self, center: Position, radius: f32, color: Color, width: f32) {
        self.push(format!(
            r#"{{"op":"stroke_circle","x":{:.2},"y":{:.2},"r":{:.2},"color":"{}","width":{:.2}}}"#,
            center.x,
            center.y,
            radius,
            css_color(color),
            width
        ));
    }

    fn line(&mut self, from: Position, to: Position, color: Color, width: f32) {
        self.push(format!(
            r#"{{"op":"line","x1":{:.2},"y1":{:.2},"x2":{:.2},"y2":{:.2},"color":"{}","width":{:.2}}}"#,
            from.x, from.y, to.x, to.y, css_color(color), width
        ));
    }

    fn text(&mut self, pos: Position, text: &str, style: &dewey::core::TextStyle) {
        self.push(format!(
            r#"{{"op":"text","x":{:.2},"y":{:.2},"size":{:.2},"color":"{}","text":"{}"}}"#,
            pos.x,
            pos.y,
            style.font_size,
            css_color(style.color),
            escape(text)
        ));
    }

    fn measure_text(&self, text: &str, style: &dewey::core::TextStyle) -> dewey::core::Size {
        // An estimate, because the real measurement lives in the browser.
        // `paint_page` fits each run to the width the document reserved, so
        // this feeds that decision: a recording made here will differ slightly
        // from what the browser lays out, which is the price of deciding the
        // fit on this side rather than shipping both widths.
        dewey::core::Size::new(
            text.chars().count() as f32 * style.font_size * 0.5,
            style.font_size,
        )
    }

    fn push_clip(&mut self, rect: Rect) {
        self.clip_depth += 1;
        self.push(format!(
            r#"{{"op":"push_clip","x":{:.2},"y":{:.2},"w":{:.2},"h":{:.2}}}"#,
            rect.x, rect.y, rect.width, rect.height
        ));
    }

    fn pop_clip(&mut self) {
        self.clip_depth = self.clip_depth.saturating_sub(1);
        self.push(r#"{"op":"pop_clip"}"#.to_string());
    }

    fn fill_path(&mut self, points: &[Position], color: Color) {
        self.push(format!(
            r#"{{"op":"fill_path","points":{},"color":"{}"}}"#,
            points_json(points),
            css_color(color)
        ));
    }

    fn stroke_path(&mut self, points: &[Position], color: Color, width: f32) {
        self.push(format!(
            r#"{{"op":"stroke_path","points":{},"color":"{}","width":{:.2}}}"#,
            points_json(points),
            css_color(color),
            width
        ));
    }

    fn draw_image(&mut self, rect: Rect, image: &ImageData<'_>) {
        // Glyph masks are inlined; scanned pages are not.
        //
        // Every glyph on the page arrives here, so a host that is only given
        // geometry draws text as a field of empty rectangles -- which is what
        // the browser did once glyphs became masks. They are small and they
        // repeat: one page uses a hundred or so distinct glyph-and-size
        // combinations across thousands of instances, so each is sent once
        // under a content key and referenced after that.
        //
        // A large image is still left to the host. A scanned page inlined per
        // frame would be megabytes of JSON, and the host already resolves
        // those by index.
        // A photograph is sent at the size it is drawn, not the size it was
        // scanned. A 2700-pixel-wide picture placed in a 400-pixel column
        // costs forty times its useful weight as base64, and the host would
        // throw the difference away on the first draw. Sampling down here is
        // what makes page images affordable over this transport at all.
        let scaled = fit_to_draw(image, rect, self.raster_scale);
        let (width, height, pixels_ref) = match &scaled {
            Some((w, h, bytes)) => (*w, *h, bytes.as_slice()),
            None => (image.width, image.height, image.pixels),
        };

        let inline = pixels_ref.len() <= MAX_INLINE_IMAGE_BYTES;
        let key = match inline {
            true => Some(content_key(pixels_ref)),
            false => None,
        };
        let pixels = match &key {
            // Sent once. A repeat carries the key alone.
            Some(key) if self.images.insert(key.clone()) => {
                format!(r#","pixels":"{}""#, irondocuments::engine::b64e(pixels_ref))
            }
            _ => String::new(),
        };
        let key = match &key {
            Some(key) => format!(r#","key":"{key}""#),
            None => String::new(),
        };
        self.push(format!(
            r#"{{"op":"image","x":{:.2},"y":{:.2},"w":{:.2},"h":{:.2},"iw":{},"ih":{}{key}{pixels}}}"#,
            rect.x, rect.y, rect.width, rect.height, width, height
        ));
    }
}

/// Slack for arithmetic, not for judgement.
///
/// A clip that is a rectangle in user space arrives here through a matrix
/// multiply and can miss square by a rounding error. This absorbs that and
/// nothing else. Half a point was tried instead, on the theory that a lean too
/// small to see is not a lean; over 681 pages it changed **nothing**, so the
/// smaller and more honest number is the one kept.
const CLIP_SQUARE_ENOUGH: f64 = 1e-6;

/// Whether a subpath is close enough to an axis-aligned rectangle to say
/// nothing its bounding box does not.
///
/// Four corners with every edge horizontal or vertical to within
/// [`CLIP_SQUARE_ENOUGH`]. A closing vertex repeating the first is expected and
/// ignored; anything else -- a trapezoid, a rotated box, a triangle, a
/// staircase -- is a shape that has to be carried.
fn is_rectangle(sp: &[[f64; 2]]) -> bool {
    let mut p = sp;
    if p.len() >= 2 && p[0] == p[p.len() - 1] {
        p = &p[..p.len() - 1];
    }
    if p.len() != 4 {
        return false;
    }
    (0..4).all(|i| {
        let (a, b) = (p[i], p[(i + 1) % 4]);
        (a[0] - b[0]).abs().min((a[1] - b[1]).abs()) <= CLIP_SQUARE_ENOUGH
    })
}

fn to_points(subpath: &[[f64; 2]], transform: &Transform) -> Vec<Position> {
    subpath
        .iter()
        .map(|point| transform.point(point[0], point[1]))
        .collect()
}

fn to_color(color: [f64; 4]) -> Color {
    Color::rgba(
        color[0] as f32,
        color[1] as f32,
        color[2] as f32,
        color[3] as f32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dewey::backend::image_buffer::ImagePainter;

    fn list(ops: Vec<RenderOp>) -> DisplayList {
        DisplayList {
            page_number: 1,
            width: 100.0,
            height: 100.0,
            ops,
        }
    }

    fn area() -> Rect {
        Rect::new(0.0, 0.0, 100.0, 100.0)
    }

    #[test]
    fn the_y_axis_is_flipped_exactly_once() {
        let transform = Transform::fit(&list(Vec::new()), area(), 1.0);
        // A point at the document's top (y = height) lands at the screen's top.
        assert!(transform.point(0.0, 100.0).y < 1.0);
        // A point at the document's bottom lands at the screen's bottom.
        assert!(transform.point(0.0, 0.0).y > 99.0);
    }

    /// An even-odd path with a subpath inside another leaves a hole.
    ///
    /// This is what a table border is: two rounded rectangles a fraction of a
    /// point apart. Filling the subpaths one at a time paints the hole solid,
    /// and a page of bordered cells becomes a page of filled blocks.
    #[test]
    fn a_subpath_inside_another_is_a_hole_and_not_a_fill() {
        let ring = vec![
            vec![
                Position::new(10.0, 10.0),
                Position::new(90.0, 10.0),
                Position::new(90.0, 90.0),
                Position::new(10.0, 90.0),
            ],
            vec![
                Position::new(30.0, 30.0),
                Position::new(70.0, 30.0),
                Position::new(70.0, 70.0),
                Position::new(30.0, 70.0),
            ],
        ];
        let paint = |even_odd: bool| -> (u8, u8) {
            let mut painter = ImagePainter::new(100, 100);
            fill_winding(&mut painter, &ring, even_odd, Color::BLACK);
            let px = painter.pixels();
            let at = |x: usize, y: usize| px[(y * 100 + x) * 4 + 3];
            // The band between the two squares, and the middle of the hole.
            (at(20, 50), at(50, 50))
        };
        let (band, hole) = paint(true);
        assert!(band > 200, "the ring itself is painted: {band}");
        assert_eq!(hole, 0, "the inner subpath is a hole, not a fill");

        // Under the nonzero rule the same two squares wind the same way, so
        // the middle is filled. The rule has to be read, not assumed.
        let (band, middle) = paint(false);
        assert!(band > 200, "{band}");
        assert!(middle > 200, "nonzero winding fills the middle: {middle}");
    }

    /// The painter must actually clip. Scoping the clips correctly means
    /// nothing if a path can still be drawn outside one.
    #[test]
    fn a_path_outside_the_clip_is_not_drawn() {
        let mut painter = ImagePainter::new(100, 100);
        painter.push_clip(Rect::new(0.0, 0.0, 100.0, 20.0));
        // A square well below the clip band.
        painter.fill_path(
            &[
                Position::new(10.0, 50.0),
                Position::new(90.0, 50.0),
                Position::new(90.0, 90.0),
                Position::new(10.0, 90.0),
            ],
            Color::rgba(0.0, 0.0, 0.0, 1.0),
        );
        painter.pop_clip();
        let pixels = painter.pixels();
        let ink = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 8 && px[0] < 128)
            .count();
        assert_eq!(ink, 0, "a path outside the clip must not reach the surface");
    }

    /// A clip belongs to the `q`/`Q` pair that narrowed it.
    ///
    /// A `Q` that saved no clip of its own must not release the one around
    /// it. Popping one clip per Restore let clipped-away artwork escape onto
    /// the page -- and, where a state clipped twice, cut away artwork that
    /// belonged there.
    #[test]
    fn a_clip_outlives_a_save_and_restore_that_did_not_touch_it() {
        let ops = vec![
            RenderOp::Clip {
                rect: [10.0, 10.0, 40.0, 40.0],
                subpaths: Vec::new(),
            },
            // A state that clips nothing: its Restore is not about that clip.
            RenderOp::Save,
            RenderOp::Restore,
            RenderOp::Fill {
                subpaths: vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0]]],
                color: [0.0, 0.0, 0.0, 1.0],
                even_odd: false,
            },
        ];
        let mut painter = RecordingPainter::new();
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        let json = painter.to_json();
        let fill_at = json.find(r#""op":"fill_path""#).expect("the fill");
        let before = &json[..fill_at];
        // One clip for the page and one for the document's own; neither
        // released before the fill that they contain.
        assert_eq!(
            before.matches(r#""op":"push_clip""#).count(),
            2,
            "page clip and document clip: {before:.200}"
        );
        assert_eq!(
            before.matches(r#""op":"pop_clip""#).count(),
            0,
            "nothing should have been released yet"
        );
    }

    /// Whatever the list leaves open is closed, and never more than that.
    #[test]
    fn clips_are_balanced_however_the_list_ends() {
        for ops in [
            // Clipped and never restored.
            vec![RenderOp::Clip {
                rect: [1.0, 1.0, 9.0, 9.0],
                subpaths: Vec::new(),
            }],
            // Restored more often than saved, as a damaged file can be.
            vec![RenderOp::Restore, RenderOp::Restore, RenderOp::Restore],
            // Two clips in one state, released together.
            vec![
                RenderOp::Save,
                RenderOp::Clip {
                    rect: [1.0, 1.0, 9.0, 9.0],
                    subpaths: Vec::new(),
                },
                RenderOp::Clip {
                    rect: [2.0, 2.0, 8.0, 8.0],
                    subpaths: Vec::new(),
                },
                RenderOp::Restore,
            ],
        ] {
            let mut painter = RecordingPainter::new();
            paint_page(
                &mut painter,
                &list(ops),
                Transform::fit(&list(Vec::new()), area(), 1.0),
                &[],
                &crate::glyphs::FontSet::without_substitution(b""),
            );
            let json = painter.to_json();
            assert_eq!(
                json.matches(r#""op":"push_clip""#).count(),
                json.matches(r#""op":"pop_clip""#).count(),
                "every clip is released exactly once: {json:.300}"
            );
        }
    }

    #[test]
    fn a_fill_lands_where_the_document_put_it() {
        let mut painter = ImagePainter::new(100, 100);
        // A square in the document's bottom-left quadrant.
        let ops = vec![RenderOp::Fill {
            subpaths: vec![vec![[10.0, 10.0], [40.0, 10.0], [40.0, 40.0], [10.0, 40.0]]],
            color: [1.0, 0.0, 0.0, 1.0],
            even_odd: false,
        }];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );

        // The page is filled white first, and white also has r > 0.9 — so red
        // is identified by the *absence* of green, not the presence of red.
        let filled = painter.get_pixel(25, 75);
        assert!(
            filled.r > 0.9 && filled.g < 0.5,
            "fill is in the wrong place"
        );

        // Bottom-left in document space is high y on screen, so the top must
        // still be the untouched white page.
        let empty = painter.get_pixel(25, 25);
        assert!(empty.g > 0.9, "fill leaked to the top of the page");
    }

    #[test]
    fn an_image_is_drawn_when_its_texture_resolves() {
        let mut painter = ImagePainter::new(100, 100);
        let ops = vec![RenderOp::Image {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
            name: "Im1".into(),
            alpha: 1.0,
            tint: None,
            mat: None,
        }];
        let texture = Texture {
            name: "Im1".into(),
            width: 1,
            height: 1,
            rgba: vec![0, 255, 0, 255],
        };
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            std::slice::from_ref(&texture),
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        // Green, not the white page: check red is gone rather than green present.
        let drawn = painter.get_pixel(50, 50);
        assert!(drawn.g > 0.9 && drawn.r < 0.5, "the texture did not draw");
    }

    /// A watermark is a picture at half strength, and it has to read as one.
    ///
    /// The op's alpha is the only thing standing between "a logo behind the
    /// text" and "a photograph on top of it": the pixels are identical either
    /// way, and the document says which it meant only in `ca`.
    #[test]
    fn an_image_is_painted_at_the_alpha_the_op_carries() {
        let render = |alpha: f64| {
            let mut painter = ImagePainter::new(100, 100);
            let ops = vec![RenderOp::Image {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
                name: "Im1".into(),
                alpha,
                tint: None,
                mat: None,
            }];
            let texture = Texture {
                name: "Im1".into(),
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            };
            paint_page(
                &mut painter,
                &list(ops),
                Transform::fit(&list(Vec::new()), area(), 1.0),
                std::slice::from_ref(&texture),
                &crate::glyphs::FontSet::without_substitution(b""),
            );
            painter.get_pixel(50, 50).r
        };

        // Black on a white page: opaque is black, half is grey, and the page
        // still shows through.
        assert!(render(1.0) < 0.1, "an opaque image should cover the page");
        let half = render(0.5);
        assert!(
            (0.35..=0.65).contains(&half),
            "half alpha over a white page should be mid-grey, got {half}"
        );
    }

    /// An image is cut to the shape of its clip, not to the shape's box.
    #[test]
    fn an_image_is_cut_to_a_clip_that_is_not_a_rectangle() {
        // A triangle over the left half of a 4x4 image's box.
        let px = vec![255u8; 4 * 4 * 4];
        let tri = vec![vec![
            Position::new(0.0, 0.0),
            Position::new(4.0, 0.0),
            Position::new(0.0, 4.0),
        ]];
        let out = cut_to_shapes(&px, 4, 4, Rect::new(0.0, 0.0, 4.0, 4.0), &[tri])
            .expect("a shape was given");
        // Top-left is inside the triangle, bottom-right is not.
        assert_eq!(out[3], 255, "the covered corner keeps its alpha");
        let far = (3usize * 4 + 3) * 4 + 3;
        assert_eq!(out[far], 0, "the corner outside is cleared");
    }

    /// One clip path is one region, however many subpaths draw it.
    ///
    /// A ring is two circles, and a point between them is inside the region
    /// even though it is inside only one of the circles. Treating each subpath
    /// as a region of its own and demanding a point be inside all of them
    /// empties every clip drawn with more than one -- which on one brochure
    /// erased the page, and on the corpus cost 0.9 across eighteen pages
    /// before it was caught.
    #[test]
    fn the_subpaths_of_one_clip_are_one_region() {
        let px = vec![255u8; 4 * 4 * 4];
        // Two disjoint squares, as one shape: the left half and nothing else.
        let ring = vec![
            vec![
                Position::new(0.0, 0.0),
                Position::new(2.0, 0.0),
                Position::new(2.0, 4.0),
                Position::new(0.0, 4.0),
            ],
            vec![
                Position::new(10.0, 10.0),
                Position::new(12.0, 10.0),
                Position::new(12.0, 14.0),
                Position::new(10.0, 14.0),
            ],
        ];
        let out = cut_to_shapes(&px, 4, 4, Rect::new(0.0, 0.0, 4.0, 4.0), &[ring])
            .expect("a shape was given");
        // A pixel in the first square survives, though it is outside the second.
        assert_eq!(out[3], 255, "one subpath covering it is enough");
        assert_eq!(out[3 * 4 + 3], 0, "and outside both, nothing is drawn");
    }

    /// A fill under a polygon clip with a hole (such as an `O` glyph from `Tr 7`)
    /// paints only inside the ring and leaves both the outside and the counter
    /// hole untouched.
    #[test]
    fn a_fill_is_clipped_to_a_non_rectangular_clip_with_a_hole() {
        let mut painter = ImagePainter::new(100, 100);
        // Document y-up ring: outer [20..80, 20..80], inner hole [35..65, 35..65].
        let outer = vec![[20.0, 20.0], [80.0, 20.0], [80.0, 80.0], [20.0, 80.0]];
        let hole = vec![[35.0, 35.0], [35.0, 65.0], [65.0, 65.0], [65.0, 35.0]];
        let ops = vec![
            RenderOp::Save,
            RenderOp::Clip {
                rect: [20.0, 20.0, 80.0, 80.0],
                subpaths: vec![outer, hole],
            },
            RenderOp::Fill {
                subpaths: vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
                color: [1.0, 0.0, 0.0, 1.0],
                even_odd: false,
            },
            RenderOp::Restore,
        ];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        // Outside ring: white page.
        let outside = painter.get_pixel(5, 50);
        assert!(
            outside.r > 0.9 && outside.g > 0.9,
            "outside leaked: {outside:?}"
        );
        // On ring wall: red.
        let wall = painter.get_pixel(27, 50);
        assert!(
            wall.r > 0.9 && wall.g < 0.2,
            "ring wall not painted: {wall:?}"
        );
        // Inside counter hole: white page.
        let inside_hole = painter.get_pixel(50, 50);
        assert!(
            inside_hole.r > 0.9 && inside_hole.g > 0.9,
            "counter hole should remain white: {inside_hole:?}"
        );
    }

    /// A stroke under a polygon clip with a hole is cut both outside the outer
    /// contour and across the interior hole.
    #[test]
    fn a_stroke_is_clipped_to_a_polygon_clip_with_a_hole() {
        let mut painter = ImagePainter::new(100, 100);
        let outer = vec![[20.0, 20.0], [80.0, 20.0], [80.0, 80.0], [20.0, 80.0]];
        let hole = vec![[35.0, 35.0], [35.0, 65.0], [65.0, 65.0], [65.0, 35.0]];
        let ops = vec![
            RenderOp::Save,
            RenderOp::Clip {
                rect: [20.0, 20.0, 80.0, 80.0],
                subpaths: vec![outer, hole],
            },
            RenderOp::Stroke {
                subpaths: vec![vec![[0.0, 50.0], [100.0, 50.0]]],
                color: [0.0, 0.0, 0.0, 1.0],
                width: 4.0,
            },
            RenderOp::Restore,
        ];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        assert!(
            painter.get_pixel(10, 50).g > 0.9,
            "outside stroke should be clipped"
        );
        assert!(
            painter.get_pixel(27, 50).g < 0.2,
            "left ring wall should show stroke"
        );
        assert!(
            painter.get_pixel(50, 50).g > 0.9,
            "hole should cut the stroke"
        );
        assert!(
            painter.get_pixel(73, 50).g < 0.2,
            "right ring wall should show stroke"
        );
    }

    /// A clip composed of two disjoint rectangular subpaths (such as `"II"`
    /// under `Tr 7`) is not described by its bounding box: the gap between the
    /// rectangles must remain unclipped for both fills and images.
    #[test]
    fn a_multi_rectangle_clip_leaves_the_gap_between_glyphs_untouched() {
        let mut painter = ImagePainter::new(100, 100);
        let left_bar = vec![[10.0, 10.0], [30.0, 10.0], [30.0, 90.0], [10.0, 90.0]];
        let right_bar = vec![[70.0, 10.0], [90.0, 10.0], [90.0, 90.0], [70.0, 90.0]];
        let texture = Texture {
            name: "Im1".into(),
            width: 100,
            height: 100,
            rgba: [0u8, 255, 0, 255].repeat(100 * 100),
        };
        let ops = vec![
            RenderOp::Save,
            RenderOp::Clip {
                rect: [10.0, 10.0, 90.0, 90.0],
                subpaths: vec![left_bar, right_bar],
            },
            RenderOp::Fill {
                subpaths: vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
                color: [0.0, 0.0, 1.0, 1.0],
                even_odd: false,
            },
            RenderOp::Image {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
                name: "Im1".into(),
                alpha: 1.0,
                tint: None,
                mat: None,
            },
            RenderOp::Restore,
        ];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            std::slice::from_ref(&texture),
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        let left = painter.get_pixel(20, 50);
        let gap = painter.get_pixel(50, 50);
        let right = painter.get_pixel(80, 50);
        assert!(
            left.g > 0.9 && left.r < 0.2,
            "left bar should be green: {left:?}"
        );
        assert!(
            right.g > 0.9 && right.r < 0.2,
            "right bar should be green: {right:?}"
        );
        assert!(
            gap.r > 0.9 && gap.g > 0.9 && gap.b > 0.9,
            "gap between bars must stay white: {gap:?}"
        );
    }

    /// An upright placement is left alone; anything else is resampled.
    ///
    /// The cheap case has to stay cheap: almost every image on almost every
    /// page is an ordinary scaling, and resampling those would copy every
    /// photograph in a document to no purpose.
    #[test]
    fn only_a_placement_that_is_not_upright_is_resampled() {
        let px = vec![255u8; 4 * 4];
        assert!(
            placed(&px, 2, 2, [100.0, 0.0, 0.0, 50.0]).is_none(),
            "a plain positive scaling needs no resampling"
        );
        // A hair of shear is still upright: producers write matrices like
        // [1215.95 -8.49 6.07 869.86] for images nobody would call rotated.
        assert!(placed(&px, 2, 2, [1215.9, -8.4, 6.0, 869.8]).is_none());
        assert!(
            placed(&px, 2, 2, [-100.0, 0.0, 0.0, 50.0]).is_some(),
            "a negative scale is a mirror and has to be applied"
        );
        assert!(
            placed(&px, 2, 2, [0.0, 863.0, -620.0, 0.0]).is_some(),
            "a quarter turn has to be applied"
        );
    }

    /// A mirror swaps the picture left for right; a quarter turn stands it up.
    #[test]
    fn a_mirrored_placement_is_drawn_mirrored() {
        // Two columns: red on the left, blue on the right.
        let px: Vec<u8> = [
            [255u8, 0, 0, 255],
            [0, 0, 255, 255],
            [255, 0, 0, 255],
            [0, 0, 255, 255],
        ]
        .concat();
        let left = |(w, h, out): &(u32, u32, Vec<u8>)| {
            assert_eq!((*w, *h), (2, 2));
            (out[0], out[2])
        };

        // Mirrored across x: the blue column comes to the left.
        let m = placed(&px, 2, 2, [-40.0, 0.0, 0.0, 40.0]).expect("mirrored");
        let (r, b) = left(&m);
        assert!(
            b > 200 && r < 50,
            "the right-hand column should now be left"
        );

        // Upright for comparison, forced through the same routine by a
        // vertical mirror, which leaves the columns where they were.
        let v = placed(&px, 2, 2, [40.0, 0.0, 0.0, -40.0]).expect("flipped");
        let (r, b) = left(&v);
        assert!(r > 200 && b < 50, "a vertical flip must not swap columns");
    }

    /// Nothing outside the unit square is drawn.
    ///
    /// A sheared placement's bounding box is larger than the parallelogram
    /// inside it, and the corners left over are not part of the picture.
    #[test]
    fn the_corners_a_shear_leaves_over_stay_empty() {
        let px = vec![255u8; 4 * 4];
        let (w, h, out) = placed(&px, 2, 2, [80.0, 40.0, 0.0, 80.0]).expect("sheared");
        assert!(w > 1 && h > 1);
        // The top-left of the box is outside a parallelogram leaning right.
        assert_eq!(out[3], 0, "a corner the picture does not reach is clear");
    }

    /// A stencil is painted in the colour the op carries, not its own.
    ///
    /// An `/ImageMask` texture holds coverage in its alpha and white
    /// everywhere else, so a painter that ignores the tint draws nothing
    /// visible. That is the safe direction and the wrong picture: a masthead
    /// strip is meant to be the fill colour that was in force.
    #[test]
    fn a_stencil_is_painted_in_the_colour_the_op_carries() {
        // Coverage everywhere, no colour of its own.
        let texture = Texture {
            name: "Im1".into(),
            width: 1,
            height: 1,
            rgba: vec![255, 255, 255, 255],
        };
        let render = |tint: Option<[f64; 4]>| {
            let mut painter = ImagePainter::new(100, 100);
            let ops = vec![RenderOp::Image {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
                name: "Im1".into(),
                alpha: 1.0,
                tint,
                mat: None,
            }];
            paint_page(
                &mut painter,
                &list(ops),
                Transform::fit(&list(Vec::new()), area(), 1.0),
                std::slice::from_ref(&texture),
                &crate::glyphs::FontSet::without_substitution(b""),
            );
            painter.get_pixel(50, 50)
        };

        let red = render(Some([1.0, 0.0, 0.0, 1.0]));
        assert!(
            red.r > 0.9 && red.g < 0.1,
            "the stencil should take the op's colour"
        );
        // Half-covered by the fill's own alpha: still red, over a white page.
        let faint = render(Some([1.0, 0.0, 0.0, 0.5]));
        assert!(
            faint.g > 0.4 && faint.g < 0.6,
            "the tint's alpha is coverage too, got {faint:?}"
        );
        // Without a tint the same texture is an ordinary white picture.
        let plain = render(None);
        assert!(plain.r > 0.9 && plain.g > 0.9, "no tint, no recolouring");
    }

    /// The same picture at two opacities is two pictures on the wire.
    ///
    /// Images are cached by a key over their pixels, so fading has to happen
    /// before the key is taken -- otherwise the first placement wins and every
    /// later one is drawn at whatever opacity that one had.
    #[test]
    fn the_same_image_at_two_alphas_is_not_one_cached_image() {
        let texture = Texture {
            name: "Im1".into(),
            width: 2,
            height: 2,
            rgba: vec![9; 16],
        };
        let ops: Vec<RenderOp> = [1.0, 0.4]
            .into_iter()
            .map(|alpha| RenderOp::Image {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0,
                name: "Im1".into(),
                alpha,
                tint: None,
                mat: None,
            })
            .collect();
        let mut painter = RecordingPainter::new();
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            std::slice::from_ref(&texture),
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        let json = painter.to_json();
        assert_eq!(
            json.matches(r#""pixels":""#).count(),
            2,
            "the faded copy is different pixels and has to travel: {json}"
        );
    }

    /// An image is confined by the clip in force, like anything else.
    ///
    /// A tiling pattern draws its tile past the edge of the shape being
    /// filled and relies on the clip to cut it. If images escape clips, a
    /// pattern fill covers the page with repeats of its own tile.
    #[test]
    fn an_image_is_clipped_like_anything_else() {
        let mut painter = ImagePainter::new(100, 100);
        let texture = Texture {
            name: "Im1".into(),
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
        };
        // Clip to the left half of the page in document space, then draw an
        // image over the whole page.
        let ops = vec![
            RenderOp::Save,
            RenderOp::Clip {
                rect: [0.0, 0.0, 50.0, 100.0],
                subpaths: vec![vec![[0.0, 0.0], [50.0, 0.0], [50.0, 100.0], [0.0, 100.0]]],
            },
            RenderOp::Image {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
                name: "Im1".into(),
                alpha: 1.0,
                tint: None,
                mat: None,
            },
            RenderOp::Restore,
        ];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            std::slice::from_ref(&texture),
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        assert!(
            painter.get_pixel(25, 50).r < 0.2,
            "the clipped half is drawn"
        );
        assert!(
            painter.get_pixel(75, 50).r > 0.8,
            "the image escaped the clip"
        );
    }

    /// A clip inside a clip narrows it; it cannot widen it.
    ///
    /// Nesting is how a pattern is confined to the shape it fills: the fill's
    /// path clips, and the tile's own box clips inside that. If the inner box
    /// replaced the outer instead of intersecting it, every tile that hangs
    /// past the edge draws in full and one photograph covers the page.
    #[test]
    fn a_nested_clip_cannot_widen_the_one_around_it() {
        let mut painter = ImagePainter::new(100, 100);
        let ops = vec![
            RenderOp::Save,
            // The left half of the page.
            RenderOp::Clip {
                rect: [0.0, 0.0, 50.0, 100.0],
                subpaths: Vec::new(),
            },
            RenderOp::Save,
            // The right half: disjoint from what is already in force.
            RenderOp::Clip {
                rect: [50.0, 0.0, 100.0, 100.0],
                subpaths: Vec::new(),
            },
            RenderOp::Fill {
                subpaths: vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
                color: [0.0, 0.0, 0.0, 1.0],
                even_odd: false,
            },
            RenderOp::Restore,
            RenderOp::Restore,
        ];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        assert!(
            painter.get_pixel(75, 50).r > 0.8,
            "the inner clip widened the outer one"
        );
        assert!(
            painter.get_pixel(25, 50).r > 0.8,
            "nothing may be painted outside both"
        );
    }

    #[test]
    fn a_missing_texture_leaves_a_visible_hole_rather_than_nothing() {
        let mut painter = ImagePainter::new(100, 100);
        let ops = vec![RenderOp::Image {
            x: 10.0,
            y: 10.0,
            w: 80.0,
            h: 80.0,
            name: "absent".into(),
            alpha: 1.0,
            tint: None,
            mat: None,
        }];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );

        // The frame is gray on a white page, so look for a pixel that is
        // darker than the page — checking alpha would match the page itself.
        let frame_drawn = (0..100)
            .flat_map(|x| (0..100).map(move |y| (x, y)))
            .any(|(x, y)| painter.get_pixel(x, y).r < 0.9);
        assert!(frame_drawn, "a missing image should still show its frame");
    }

    #[test]
    fn an_unbalanced_restore_cannot_escape_the_page_clip() {
        let mut painter = ImagePainter::new(100, 100);
        // More Restores than Clips, as a damaged file can produce.
        let ops = vec![
            RenderOp::Restore,
            RenderOp::Restore,
            RenderOp::Restore,
            RenderOp::Fill {
                subpaths: vec![vec![[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]],
                color: [1.0, 0.0, 0.0, 1.0],
                even_odd: false,
            },
        ];
        // The test is that this returns at all with the clip stack balanced;
        // an over-pop would corrupt the surrounding UI's clipping.
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        let filled = painter.get_pixel(50, 50);
        assert!(filled.r > 0.9 && filled.g < 0.5, "the fill did not survive");
    }

    #[test]
    fn the_recording_painter_emits_valid_json_with_balanced_clips() {
        let mut painter = RecordingPainter::new();
        let ops = vec![
            RenderOp::Fill {
                subpaths: vec![vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]]],
                color: [1.0, 0.0, 0.0, 1.0],
                even_odd: false,
            },
            RenderOp::Text {
                face: 0,
                // Quotes, a backslash and a newline: exactly what breaks naive
                // string concatenation, and exactly what documents contain.
                text: "he said \"hi\"\\\n".into(),
                x: 5.0,
                y: 5.0,
                size: 12.0,
                width: 40.0,
                advances: vec![],
                codes: vec![],
                measured: false,
                rot: 0.0,
                color: [0.0, 0.0, 0.0, 1.0],
                font: "Helvetica".into(),
            },
        ];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );

        assert_eq!(
            painter.open_clips(),
            0,
            "the replayer would be left clipped"
        );

        // The whole point is that JavaScript can parse this.
        let json: serde_json::Value =
            serde_json::from_str(&painter.to_json()).expect("the recording is not valid JSON");
        let recorded = json.as_array().unwrap();
        assert!(recorded.iter().any(|op| op["op"] == "fill_path"));

        let text = recorded.iter().find(|op| op["op"] == "text").unwrap();
        assert_eq!(
            text["text"], "he said \"hi\"\\\n",
            "escaping corrupted the text"
        );
    }

    #[test]
    fn the_recording_inlines_masks_but_not_photographs() {
        // An image travels at the size it is drawn. A 512-pixel picture in a
        // ten-point slot is ten points of detail; sending the rest costs the
        // host a megabyte to throw away.
        let mut painter = RecordingPainter::new();
        let page_sized = vec![255u8; 512 * 512 * 4];
        painter.draw_image(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            &ImageData::new(512, 512, &page_sized),
        );
        let json = painter.to_json();
        assert!(
            json.contains("\"pixels\":"),
            "sampled down, it is small enough to send"
        );
        assert!(
            json.contains("\"iw\":10"),
            "and it is sent at the size it is drawn: {json:.120}"
        );
        assert!(
            json.len() < 4096,
            "a quarter-megapixel image in a ten-point slot should cost              hundreds of bytes, not hundreds of thousands: {} bytes",
            json.len()
        );

        let mut painter = RecordingPainter::new();
        let mask = vec![255u8; 12 * 14 * 4];
        painter.draw_image(
            Rect::new(0.0, 0.0, 12.0, 14.0),
            &ImageData::new(12, 14, &mask),
        );
        assert!(
            painter.to_json().contains("\"pixels\":"),
            "a glyph mask has to travel, or text does not render at all"
        );
    }

    #[test]
    fn zoom_scales_the_page_without_moving_its_origin_off_centre() {
        let page = list(Vec::new());
        let small = Transform::fit(&page, area(), 1.0);
        let large = Transform::fit(&page, area(), 2.0);
        assert!(large.scale > small.scale);
        assert_eq!(large.page_height, small.page_height);
    }

    fn text_op(text: &str, width: f64, rot: f64) -> RenderOp {
        RenderOp::Text {
            face: 0,
            text: text.into(),
            x: 10.0,
            y: 50.0,
            size: 12.0,
            width,
            // One advance per character, summing to `width`, as a real PDF's do.
            advances: vec![width / text.chars().count() as f64; text.chars().count()],
            codes: text.chars().map(|c| c as u32).collect(),
            measured: false,
            rot,
            color: [0.0, 0.0, 0.0, 1.0],
            font: "Times".into(),
        }
    }

    /// A run drawn at its natural width overruns the slot the document gave it
    /// and collides with the next run -- the overlapping sentences this used to
    /// render. The run must be fitted to the width the document reserved.
    #[test]
    fn a_run_is_fitted_to_the_width_the_document_reserved() {
        let mut painter = RecordingPainter::new();
        // A slot far narrower than this text measures at size 12.
        let ops = vec![text_op("a sentence that is much too wide", 20.0, 0.0)];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        let json = painter.to_json();
        let drawn: Vec<&str> = json.matches(r#""op":"text""#).collect();
        assert_eq!(drawn.len(), 1, "the run should be laid out in one call");
        // Size reduced from 12 to fit, but floored rather than made unreadable.
        let size = json
            .split(r#""size":"#)
            .nth(1)
            .and_then(|rest| rest.split(',').next())
            .and_then(|n| n.parse::<f32>().ok())
            .expect("a size in the recording");
        assert!(size < 12.0, "expected the run to be fitted, got {size}");
        // A floor, not an exact value: the comparison is in f32, where
        // 12.0 * 0.6 is not exactly 7.2.
        assert!(size >= 12.0 * 0.6 - 0.01, "expected a floor, got {size}");
    }

    /// A run that already fits must not be resized: shrinking text that was
    /// never going to collide would make every page subtly too small.
    #[test]
    fn a_run_that_fits_is_left_alone() {
        let mut painter = RecordingPainter::new();
        let ops = vec![text_op("hi", 400.0, 0.0)];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        assert!(
            painter.to_json().contains(r#""size":12.00"#),
            "a fitting run should keep its size: {}",
            painter.to_json()
        );
    }

    /// Rotated text has no layout call that can place it, so it is walked glyph
    /// by glyph along its baseline. Without this an arXiv stamp meant for the
    /// margin is drawn straight across the body text.
    #[test]
    fn rotated_text_runs_along_its_baseline() {
        let mut painter = RecordingPainter::new();
        let quarter_turn = std::f64::consts::FRAC_PI_2;
        let ops = vec![text_op("abc", 30.0, quarter_turn)];
        paint_page(
            &mut painter,
            &list(ops),
            Transform::fit(&list(Vec::new()), area(), 1.0),
            &[],
            &crate::glyphs::FontSet::without_substitution(b""),
        );
        let json = painter.to_json();
        assert_eq!(
            json.matches(r#""op":"text""#).count(),
            3,
            "each glyph should be placed: {json}"
        );
        // Quarter turn: the glyphs advance up the page, so x stays put and y
        // changes. Getting this wrong is what drew the stamp horizontally.
        // Parse the text ops only: the page fill and the clip carry
        // coordinates too, and reading those instead is how this test first
        // "failed" against correct output.
        let glyphs: Vec<(f32, f32)> = json
            .split(r#"{"op":"text","#)
            .skip(1)
            .map(|entry| {
                let field = |name: &str| {
                    entry
                        .split(&format!(r#""{name}":"#))
                        .nth(1)
                        .and_then(|rest| rest.split(',').next())
                        .and_then(|n| n.trim_matches('"').parse::<f32>().ok())
                        .expect("a coordinate")
                };
                (field("x"), field("y"))
            })
            .collect();
        assert_eq!(glyphs.len(), 3, "each glyph should be placed: {json}");
        assert_eq!(glyphs[0].0, glyphs[1].0, "x must not advance: {json}");
        assert!(
            glyphs[0].1 > glyphs[1].1,
            "y must advance up the page: {json}"
        );
    }
}

#[cfg(test)]
mod substitution_render {
    use super::*;

    /// A document that embeds no fonts at all must still draw glyphs, by
    /// standing in a system face. Without that it can only be laid out with
    /// the UI font, which is the approximation this work exists to remove.
    /// A glyph is drawn at the size the page is shown at, not the size the
    /// page is written in.
    ///
    /// Every position in a recording goes through the transform; the masks
    /// have to as well. When they did not, a page shown at less than 1:1 --
    /// which is every page that fits a window, and every page on a phone --
    /// drew full-size letters against shrunken advances, and the words closed
    /// up into a solid bar of ink. The two agree here or the text is wrong at
    /// every zoom but one.
    #[test]
    fn glyph_masks_scale_with_the_page() {
        let Some(pdf) = sample_document() else {
            eprintln!("skipping: no sample document present");
            return;
        };
        let Ok(session) = crate::session::Session::open(pdf) else {
            panic!("the document should open");
        };
        let list = session.display_list().expect("page geometry");

        // The same page at two sizes, one twice the other.
        let widths = |scale: f32| -> Vec<f32> {
            let area = Rect::new(0.0, 0.0, 612.0 * scale, 792.0 * scale);
            let mut painter = RecordingPainter::new();
            paint_page(
                &mut painter,
                &list,
                Transform::fit(&list, area, 1.0),
                &[],
                session.fonts(),
            );
            let json = painter.to_json();
            json.split("{\"op\":\"image\",")
                .skip(1)
                .filter_map(|entry| {
                    entry
                        .split("\"w\":")
                        .nth(1)?
                        .split([',', '}'])
                        .next()?
                        .parse::<f32>()
                        .ok()
                })
                .collect()
        };

        // Measured at readable sizes: every mask carries a couple of pixels of
        // anti-aliased edge whatever its size, so the ratio approaches two
        // from below rather than reaching it. Measuring small letters would
        // measure mostly edge.
        let small = widths(4.0);
        let large = widths(8.0);
        assert!(!small.is_empty(), "the page should draw glyphs");
        assert_eq!(small.len(), large.len(), "the same glyphs either way");

        let total_small: f32 = small.iter().sum();
        let total_large: f32 = large.iter().sum();
        let ratio = total_large / total_small;
        assert!(
            (1.7..2.1).contains(&ratio),
            "doubling the page should very nearly double the glyphs: {ratio}"
        );
    }

    /// A PDF with embedded fonts, wherever the test happens to be run from.
    fn sample_document() -> Option<Vec<u8>> {
        for path in [
            "../../demos/sample.pdf",
            "../../../demos/sample.pdf",
            "demos/sample.pdf",
        ] {
            if let Ok(bytes) = std::fs::read(path) {
                return Some(bytes);
            }
        }
        None
    }

    #[test]
    fn a_document_with_no_embedded_fonts_still_draws_glyphs() {
        let Ok(pdf) = std::fs::read("../../../website/public/shannon1948.pdf")
            .or_else(|_| std::fs::read("../../website/public/shannon1948.pdf"))
            .or_else(|_| std::fs::read("../website/public/shannon1948.pdf"))
            .or_else(|_| std::fs::read("website/public/shannon1948.pdf"))
        else {
            eprintln!("skipping: shannon1948.pdf not present");
            return;
        };
        let Ok(session) = crate::session::Session::open(pdf) else {
            panic!("the document should open");
        };
        assert!(
            session.fonts().is_empty(),
            "this document embeds nothing; that is the point of the test"
        );

        let list = session.display_list().expect("page geometry");
        let area = Rect::new(0.0, 0.0, 612.0, 792.0);
        let mut painter = RecordingPainter::new();
        paint_page(
            &mut painter,
            &list,
            Transform::fit(&list, area, 1.0),
            &[],
            session.fonts(),
        );
        let json = painter.to_json();

        // Glyphs are drawn as image masks; text laid out by the painter's own
        // font would appear as `text` operations instead.
        let glyphs = json.matches(r#""op":"image""#).count();
        let laid_out = json.matches(r#""op":"text""#).count();
        if glyphs == 0 {
            eprintln!("skipping: no system face available to substitute");
            return;
        }
        assert!(
            glyphs > 200,
            "a page of prose should be hundreds of glyphs, got {glyphs}"
        );
        assert_eq!(
            laid_out, 0,
            "nothing should fall back once a face is available"
        );
    }
}

#[cfg(test)]
mod render_report {
    use super::*;

    /// Count the images a build cannot turn into pixels.
    ///
    /// A page names an image and the painter finds no texture for it, so it
    /// draws a grey frame instead. That is deliberate -- a hole is honest --
    /// but it means a whole class of undecodable image can go missing across a
    /// corpus without a single test failing and without the ink metric moving
    /// much, because a frame has ink of its own. Run this on two revisions and
    /// diff the totals.
    ///
    /// `APDF_CORPUS_PDFS=<dir> [APDF_CORPUS_PAGES=n] cargo test --release
    /// -- --ignored images_without_pixels`
    #[test]
    #[ignore = "needs a tree of documents; run deliberately"]
    fn images_without_pixels() {
        let Ok(root) = std::env::var("APDF_CORPUS_PDFS") else {
            eprintln!("set APDF_CORPUS_PDFS to a directory of documents");
            return;
        };
        let pages: usize = std::env::var("APDF_CORPUS_PAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);

        let (mut placed, mut missing, mut affected) = (0usize, 0usize, 0usize);
        let documents = documents_under(&root);
        for path in &documents {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(mut session) = crate::session::Session::open(bytes) else {
                continue;
            };
            let mut absent_here = 0usize;
            for page in 1..=pages.min(session.page_count()) {
                if page > 1 {
                    session.next_page();
                }
                let Ok(list) = session.display_list() else {
                    continue;
                };
                let textures = session.textures(1200 * 1600);
                for op in &list.ops {
                    let RenderOp::Image { name, .. } = op else {
                        continue;
                    };
                    placed += 1;
                    if !textures.iter().any(|t| t.name == *name) {
                        missing += 1;
                        absent_here += 1;
                    }
                }
            }
            if absent_here > 0 {
                affected += 1;
                eprintln!("{}: {absent_here} without pixels", path.display());
            }
        }
        eprintln!(
            "{} documents, first {pages} pages each: {missing} of {placed} placed images have no texture, across {affected} documents",
            documents.len()
        );
    }

    /// Every `.pdf` under a directory, in a stable order.
    fn documents_under(root: &str) -> Vec<std::path::PathBuf> {
        let mut queue = vec![std::path::PathBuf::from(root)];
        let mut documents = Vec::new();
        while let Some(dir) = queue.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                match path.is_dir() {
                    true => queue.push(path),
                    false
                        if path
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("pdf")) =>
                    {
                        documents.push(path)
                    }
                    false => {}
                }
            }
        }
        documents.sort();
        documents
    }

    /// Report every image placed other than upright.
    ///
    /// A PDF image is painted into the *unit square* under the current
    /// transform, so that transform may turn it, mirror it or shear it. The
    /// display list long carried only a bounding box, which keeps none of
    /// that: a photograph placed with a quarter turn came out lying on its
    /// side and stretched to the box it would have filled.
    ///
    /// `APDF_CORPUS_PDFS=<dir> [APDF_CORPUS_PAGES=n] cargo test --release
    /// -- --ignored images_placed_askew`
    #[test]
    #[ignore = "needs a tree of documents; run deliberately"]
    fn images_placed_askew() {
        let Ok(root) = std::env::var("APDF_CORPUS_PDFS") else {
            eprintln!("set APDF_CORPUS_PDFS to a directory of documents");
            return;
        };
        let pages: usize = std::env::var("APDF_CORPUS_PAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);

        let (mut upright, mut mirrored, mut turned, mut sheared, mut docs) = (0, 0, 0, 0, 0);
        let documents = documents_under(&root);
        for path in &documents {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(mut session) = crate::session::Session::open(bytes) else {
                continue;
            };
            let mut here = Vec::new();
            for page in 1..=pages.min(session.page_count()) {
                if page > 1 {
                    session.next_page();
                }
                let Ok(list) = session.display_list() else {
                    continue;
                };
                for op in &list.ops {
                    let RenderOp::Image { mat: Some(m), .. } = op else {
                        continue;
                    };
                    let (a, b, c, d) = (m[0], m[1], m[2], m[3]);
                    let scale = a.abs().max(b.abs()).max(c.abs()).max(d.abs());
                    let flat = |v: f64| v.abs() <= scale * 0.02;
                    match (flat(b) && flat(c), flat(a) && flat(d)) {
                        (true, _) if a > 0.0 && d > 0.0 => upright += 1,
                        (true, _) => {
                            mirrored += 1;
                            here.push(format!("p{page} mirrored"));
                        }
                        (_, true) => {
                            turned += 1;
                            here.push(format!("p{page} quarter turn"));
                        }
                        _ => {
                            sheared += 1;
                            here.push(format!("p{page} sheared"));
                        }
                    }
                }
            }
            if !here.is_empty() {
                docs += 1;
                eprintln!("{}: {}", path.display(), here.join(", "));
            }
        }
        eprintln!(
            "{} documents, first {pages} pages each: {upright} upright, {mirrored} mirrored, {turned} turned, {sheared} sheared, across {docs} documents",
            documents.len()
        );
    }

    /// Count the inline images a tree of documents actually draws.
    ///
    /// `BI ... ID ... EI` cannot be counted by searching bytes: the samples
    /// are binary and two of them spell `BI` often enough that a grep over a
    /// corpus reports thousands where the interpreter reaches a handful. Only
    /// the lexer knows, so only the lexer is asked.
    ///
    /// `APDF_CORPUS_PDFS=<dir> [APDF_CORPUS_PAGES=n] cargo test --release
    /// -- --ignored inline_images_reached`
    #[test]
    #[ignore = "needs a tree of documents; run deliberately"]
    fn inline_images_reached() {
        let Ok(root) = std::env::var("APDF_CORPUS_PDFS") else {
            eprintln!("set APDF_CORPUS_PDFS to a directory of documents");
            return;
        };
        let pages: usize = std::env::var("APDF_CORPUS_PAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);

        let (mut total, mut documents_with) = (0usize, 0usize);
        let documents = documents_under(&root);
        for path in &documents {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(mut session) = crate::session::Session::open(bytes) else {
                continue;
            };
            let mut here = 0usize;
            for page in 1..=pages.min(session.page_count()) {
                if page > 1 {
                    session.next_page();
                }
                let Ok(list) = session.display_list() else {
                    continue;
                };
                here += list
                    .ops
                    .iter()
                    .filter(|op| {
                        matches!(op, RenderOp::Image { name, .. } if name.starts_with("inline "))
                    })
                    .count();
            }
            if here > 0 {
                documents_with += 1;
                total += here;
                eprintln!("{}: {here} inline", path.display());
            }
        }
        eprintln!(
            "{} documents, first {pages} pages each: {total} inline images drawn, across {documents_with} documents",
            documents.len()
        );
    }

    /// A picture too big for the inline bound is sampled down, not dropped.
    ///
    /// The recording protocol lets an image be sent as geometry alone, for a
    /// host that already holds the pixels and can resolve them itself. The
    /// browser does. Neither mobile shell does, so on Android and iOS the one
    /// image on the page that most needed sending -- the full-page background
    /// photograph, the only one large enough to trip the bound -- was the one
    /// that never arrived, and the page drew an empty frame.
    ///
    /// This is the same class of mistake as the mobile texture gap that came
    /// before it: a fallback path that reads as reasonable, taken by exactly
    /// the case it ruins. The fix is not to teach two more hosts a protocol --
    /// one of which cannot even be built on this machine -- but to stop
    /// producing the op that needs it.
    #[test]
    fn an_image_over_the_inline_bound_is_still_sent() {
        // 2400 x 1600 is 15 MB of RGBA, comfortably past the 6 MB bound, and
        // it is drawn at a size that would not otherwise trigger sampling.
        let (w, h) = (2400u32, 1600u32);
        let pixels = vec![200u8; w as usize * h as usize * 4];
        let image = ImageData {
            width: w,
            height: h,
            pixels: &pixels,
        };
        let mut painter = RecordingPainter {
            raster_scale: 4.0,
            ..RecordingPainter::default()
        };
        painter.draw_image(
            Rect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 533.0,
            },
            &image,
        );
        let recorded = painter.ops.join(",");
        assert!(
            recorded.contains("\"pixels\""),
            "the picture must carry its pixels: {}",
            &recorded[..recorded.len().min(300)]
        );
        assert!(
            recorded.contains("\"key\""),
            "and a key, so a repeat costs nothing"
        );
        // Whatever was sent has to be inside the bound, or the host is back to
        // being handed something it cannot draw.
        let encoded = recorded
            .split("\"pixels\":\"")
            .nth(1)
            .and_then(|t| t.split('"').next())
            .expect("the pixels field");
        assert!(
            encoded.len() / 4 * 3 <= MAX_INLINE_IMAGE_BYTES,
            "sent {} bytes, bound is {MAX_INLINE_IMAGE_BYTES}",
            encoded.len() / 4 * 3
        );
    }

    /// How many pictures a page decodes, against how many it draws.
    ///
    /// `extract_page_textures` decodes every image reachable from a page's
    /// resource dictionary. For nearly every document that is the same set the
    /// page draws, and the distinction never mattered. For a catalogue that
    /// hangs one shared resource dictionary off every page it is not the same
    /// set at all -- it is the whole document, decoded again for each page --
    /// and the difference between those two numbers is the difference between
    /// a page that renders and one that dies asking for memory.
    ///
    /// `APDF_RENDER_PDF=<file> [APDF_RENDER_PAGE=n] cargo test --release
    /// -- --ignored textures_decoded_against_drawn`
    #[test]
    #[ignore = "needs one document; run deliberately"]
    fn textures_decoded_against_drawn() {
        let Ok(path) = std::env::var("APDF_RENDER_PDF") else {
            eprintln!("set APDF_RENDER_PDF to a document");
            return;
        };
        let page: usize = std::env::var("APDF_RENDER_PAGE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        let bytes = std::fs::read(&path).expect("read the document");
        let list =
            irondocuments::engine::extract_display_list(&bytes, page).expect("a display list");
        let drawn: std::collections::HashSet<&str> = list
            .ops
            .iter()
            .filter_map(|op| match op {
                RenderOp::Image { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        let started = std::time::Instant::now();
        let decoded =
            irondocuments::engine::extract_page_textures(&bytes, page).unwrap_or_default();
        let bytes_held: usize = decoded.iter().map(|t| t.rgba.len()).sum();
        eprintln!(
            "page {page}: draws {} distinct images, decodes {} of them, {:.1} MB, in {:.1}s",
            drawn.len(),
            decoded.len(),
            bytes_held as f64 / (1 << 20) as f64,
            started.elapsed().as_secs_f64()
        );
        let wasted: usize = decoded
            .iter()
            .filter(|t| !drawn.contains(t.name.as_str()))
            .map(|t| t.rgba.len())
            .sum();
        eprintln!(
            "  {} decoded but never drawn, {:.1} MB",
            decoded
                .iter()
                .filter(|t| !drawn.contains(t.name.as_str()))
                .count(),
            wasted as f64 / (1 << 20) as f64
        );
    }

    /// A `/Mask` that cannot be turned into samples is counted, not just lost.
    ///
    /// This is the guard on a bug that cost the corpus its worst page. An
    /// image's stencil mask arrived still fax-coded, because `decode_stream`
    /// passes CCITT through untouched by design; the compressed bytes were far
    /// too short to be a page of samples, so the mask was abandoned and the
    /// image painted its own opaque background over the artwork. Nothing said
    /// so. `images_without_pixels` was satisfied -- the image had pixels -- and
    /// the page simply had a grey rectangle where a figure belonged.
    ///
    /// The decoder gap is closed, and this asserts on the thing that let it
    /// hide for so long: an abandoned mask now increments a counter, so the
    /// census can be asked whether it is ever happening rather than assumed
    /// not to be. Read it with the `soft_masks_reached` diagnostic.
    #[test]
    fn an_undecodable_stencil_mask_is_counted() {
        // A 4x4 image with a /Mask whose stream is one byte -- far short of the
        // two bytes a 4x4 one-bit stencil needs, and short in the same way a
        // still-compressed mask is short.
        let mut pdf: Vec<u8> = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.5\n");
        pdf.extend_from_slice(b"1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n");
        pdf.extend_from_slice(b"2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n");
        pdf.extend_from_slice(
            b"3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 40 40]/Contents 4 0 R\
/Resources<</XObject<</Im0 5 0 R>>>>>>endobj\n",
        );
        const CONTENT: &str = "q 40 0 0 40 0 0 cm /Im0 Do Q";
        pdf.extend_from_slice(
            format!(
                "4 0 obj<</Length {}>>stream\n{}\nendstream endobj\n",
                CONTENT.len(),
                CONTENT
            )
            .as_bytes(),
        );
        pdf.extend_from_slice(
            b"5 0 obj<</Type/XObject/Subtype/Image/Width 4/Height 4/ColorSpace/DeviceGray\
/BitsPerComponent 8/Mask 6 0 R/Length 16>>stream\n",
        );
        pdf.extend_from_slice(&[128u8; 16]);
        pdf.extend_from_slice(b"\nendstream endobj\n");
        pdf.extend_from_slice(
            b"6 0 obj<</Type/XObject/Subtype/Image/Width 4/Height 4/ImageMask true\
/BitsPerComponent 1/Length 1>>stream\n",
        );
        pdf.push(0);
        pdf.extend_from_slice(b"\nendstream endobj\nstartxref\n0\n%%EOF");

        irondocuments::engine::reset_soft_mask_census();
        let textures = irondocuments::engine::extract_page_textures(&pdf, 1).unwrap_or_default();
        let census = irondocuments::engine::soft_mask_census();
        assert_eq!(
            census.image_mask_dropped, 1,
            "an abandoned stencil should be counted, not silently dropped"
        );
        // And the image still paints, opaque, which is the safe direction --
        // an image with a mask nobody could read is better shown than hidden.
        let image = textures
            .iter()
            .find(|t| t.rgba.len() >= 4)
            .expect("a texture");
        assert!(
            image.rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255),
            "with no usable mask the image stays opaque"
        );
    }

    /// Summarise what a page's display list actually contains.
    ///
    /// When a rendered page carries ink the reference does not, the question is
    /// always "what painted that", and neither a score nor a texture listing
    /// answers it. This prints the op histogram and then the largest fills by
    /// area, with their colours and bounds, which is usually enough to
    /// recognise a panel that should have been clipped or a gradient that
    /// should have been bounded.
    ///
    /// `APDF_RENDER_PDF=<file> [APDF_RENDER_PAGE=n] [APDF_OPS_TOP=n]
    /// cargo test --release -- --ignored page_ops`
    #[test]
    #[ignore = "needs one document; run deliberately"]
    fn page_ops() {
        let Ok(path) = std::env::var("APDF_RENDER_PDF") else {
            eprintln!("set APDF_RENDER_PDF to a document");
            return;
        };
        let page: usize = std::env::var("APDF_RENDER_PAGE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        let top: usize = std::env::var("APDF_OPS_TOP")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(12);
        let bytes = std::fs::read(&path).expect("read the document");
        irondocuments::engine::reset_soft_mask_census();
        let list =
            irondocuments::engine::extract_display_list(&bytes, page).expect("a display list");
        let census = irondocuments::engine::soft_mask_census();
        eprintln!("page {page}: {:.0} x {:.0}", list.width, list.height);
        eprintln!(
            "  {} sh operators, {} bands produced; {} soft masks, {} groups masked",
            census.shadings_painted, census.shading_bands, census.seen, census.groups_masked
        );
        eprintln!(
            "  {} fills entered a mask, {} pieces came out",
            census.masked_fills_in, census.masked_fills_out
        );
        eprintln!(
            "  mask ignored at {} fills, {} strokes, {} images",
            census.mask_ignored_at_fill,
            census.mask_ignored_at_stroke,
            census.mask_ignored_at_image
        );
        eprintln!("  {} bands clipped away", census.bands_clipped_away);
        eprintln!(
            "  {} runs skipped for blank text, carrying {} glyphs",
            census.runs_dropped_blank_text, census.glyphs_dropped_blank_text
        );
        eprintln!(
            "  {} text runs reached the painter, {} ops emitted",
            census.text_runs_seen, census.text_ops_emitted
        );
        eprintln!(
            "  {} dash patterns set, {} strokes under one, {} pieces; declined {} zero-entry, {} over budget",
            census.dash_patterns_set,
            census.strokes_under_a_dash,
            census.dash_pieces,
            census.dash_declined_zero_entry,
            census.dash_declined_over_budget
        );
        // Stored size against drawn size, for the images on the page. A
        // stencil glyph denser than it is drawn loses strokes to a
        // point-sampling host; one *thinner* than it is drawn cannot, and
        // light ink on such a page has another cause entirely.
        {
            let mut session = crate::session::Session::open(bytes.clone()).expect("open");
            for _ in 1..page {
                session.next_page();
            }
            let list = session.display_list().expect("geometry");
            let scale = 1200.0 / list.width.max(1.0);
            let textures = session.textures(1200 * 1600);
            let mut ratios: Vec<(f64, u32, u32, f64, f64)> = Vec::new();
            for op in &list.ops {
                let RenderOp::Image { w, h, name, .. } = op else {
                    continue;
                };
                let Some(t) = textures.iter().find(|t| t.name == *name) else {
                    continue;
                };
                let (drawn_w, drawn_h) = (w * scale, h * scale);
                ratios.push((
                    (t.width as f64 * t.height as f64) / (drawn_w * drawn_h).max(1e-9),
                    t.width,
                    t.height,
                    drawn_w,
                    drawn_h,
                ));
            }
            ratios.sort_by(|a, b| b.0.total_cmp(&a.0));
            let image_ops = list
                .ops
                .iter()
                .filter(|op| matches!(op, RenderOp::Image { .. }))
                .count();
            eprintln!(
                "  {image_ops} image ops, {} textures, {} matched; stored-to-drawn pixel ratio:",
                textures.len(),
                ratios.len()
            );
            for (r, tw, th, dw, dh) in ratios.iter().take(4) {
                eprintln!("    {tw}x{th} stored, {dw:.1}x{dh:.1} drawn, {r:.2}x");
            }
            if let Some(mid) = ratios.get(ratios.len() / 2) {
                eprintln!("    median {:.2}x", mid.0);
            }
        }
        eprintln!(
            "  Type 3: {} glyphs drawn, {} no name, {} no procedure, {} left to a stand-in",
            census.type3_drawn, census.type3_no_name, census.type3_no_proc, census.type3_glyphs
        );

        let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
        let mut fills: Vec<(f64, [f64; 4], [f64; 4], usize)> = Vec::new();
        for op in &list.ops {
            let name = match op {
                RenderOp::Fill { .. } => "fill",
                RenderOp::Stroke { .. } => "stroke",
                RenderOp::Text { .. } => "text",
                RenderOp::Image { .. } => "image",
                RenderOp::Clip { .. } => "clip",
                RenderOp::Save => "save",
                RenderOp::Restore => "restore",
            };
            *counts.entry(name).or_default() += 1;
            if let RenderOp::Fill {
                subpaths, color, ..
            } = op
            {
                let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                let mut points = 0;
                for sp in subpaths {
                    points += sp.len();
                    for p in sp {
                        r[0] = r[0].min(p[0]);
                        r[1] = r[1].min(p[1]);
                        r[2] = r[2].max(p[0]);
                        r[3] = r[3].max(p[1]);
                    }
                }
                if points > 0 {
                    fills.push(((r[2] - r[0]) * (r[3] - r[1]), *color, r, points));
                }
            }
        }
        for (name, n) in &counts {
            eprintln!("  {name:8} {n}");
        }
        let stroke_subpaths: usize = list
            .ops
            .iter()
            .filter_map(|op| match op {
                RenderOp::Stroke { subpaths, .. } => Some(subpaths.len()),
                _ => None,
            })
            .sum();
        eprintln!("  stroke subpaths in total: {stroke_subpaths}");
        // Text, grouped by baseline angle and by whether the run named a face
        // the document embedded. A page whose ink is short can be short of
        // glyphs, short of faces, or drawing them at the wrong angle, and
        // these three numbers separate those.
        let mut by_rot: std::collections::BTreeMap<i64, (usize, usize)> = Default::default();
        let mut faceless = 0usize;
        let mut chars = 0usize;
        for op in &list.ops {
            if let RenderOp::Text {
                rot,
                text,
                codes,
                face,
                ..
            } = op
            {
                // `codes` is what the painter draws from -- a character code
                // with no Unicode meaning still has a glyph. Counting `text`
                // instead under-reports exactly those, which is the difference
                // between "we lost 140 glyphs" and "140 glyphs have no
                // Unicode".
                let drawn = codes.len().max(text.chars().count());
                let key = (rot.to_degrees().round()) as i64;
                let entry = by_rot.entry(key).or_default();
                entry.0 += 1;
                entry.1 += drawn;
                chars += drawn;
                if *face == 0 {
                    faceless += 1;
                }
            }
        }
        eprintln!(
            "  {chars} glyphs in {} text ops",
            counts.get("text").unwrap_or(&0)
        );
        for (deg, (runs, glyphs)) in &by_rot {
            eprintln!("    {deg:4}deg: {runs} runs, {glyphs} glyphs");
        }
        eprintln!("    {faceless} runs name no embedded face");
        // The widest strokes, which is where a rule that is too heavy shows.
        let mut strokes: Vec<(f64, f64, [f64; 4], [f64; 4])> = Vec::new();
        for op in &list.ops {
            if let RenderOp::Stroke {
                subpaths,
                color,
                width,
            } = op
            {
                let mut r = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
                for sp in subpaths {
                    for p in sp {
                        r[0] = r[0].min(p[0]);
                        r[1] = r[1].min(p[1]);
                        r[2] = r[2].max(p[0]);
                        r[3] = r[3].max(p[1]);
                    }
                }
                if r[0].is_finite() {
                    strokes.push(((r[2] - r[0]).max(r[3] - r[1]), *width, *color, r));
                }
            }
        }
        strokes.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        eprintln!("  longest strokes:");
        for (len, width, color, r) in strokes.iter().take(top) {
            eprintln!(
                "    {len:7.1} long, {width:.2} wide, rgba({:.2},{:.2},{:.2},{:.2})  [{:.0},{:.0} to {:.0},{:.0}]",
                color[0], color[1], color[2], color[3], r[0], r[1], r[2], r[3]
            );
        }
        eprintln!("  clip paths that are not axis-aligned rectangles:");
        for op in &list.ops {
            if let RenderOp::Clip { rect, subpaths } = op {
                for sp in subpaths {
                    if sp.len() < 3 || is_rectangle(sp) {
                        continue;
                    }
                    // How far the shape departs from its own bounding box, as
                    // the largest off-axis run of any edge.
                    let mut skew: f64 = 0.0;
                    for i in 0..sp.len() {
                        let (p, q) = (sp[i], sp[(i + 1) % sp.len()]);
                        skew = skew.max((p[0] - q[0]).abs().min((p[1] - q[1]).abs()));
                    }
                    eprintln!(
                        "    {} pts, skew {skew:.3}, box [{:.0},{:.0} to {:.0},{:.0}]",
                        sp.len(),
                        rect[0],
                        rect[1],
                        rect[2],
                        rect[3]
                    );
                }
            }
        }
        fills.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let page_area = list.width * list.height;
        eprintln!("  largest fills (page area {page_area:.0}):");
        for (area, color, r, points) in fills.iter().take(top) {
            eprintln!(
                "    {:>6.1}% of the page  rgba({:.2},{:.2},{:.2},{:.2})  [{:.0},{:.0} to {:.0},{:.0}]  {points} pts",
                area / page_area * 100.0,
                color[0],
                color[1],
                color[2],
                color[3],
                r[0],
                r[1],
                r[2],
                r[3]
            );
        }
    }

    /// List every picture a page decodes to one flat colour.
    ///
    /// A texture that decodes to a single tone is drawn, counts as present,
    /// and satisfies every diagnostic that asks whether an image has pixels --
    /// while covering whatever is under it with a rectangle of paint. It is
    /// the failure mode that hides from `images_without_pixels`, because the
    /// image is not missing; it is wrong.
    ///
    /// `APDF_RENDER_PDF=<file> [APDF_RENDER_PAGE=n] cargo test --release
    /// -- --ignored flat_textures`
    #[test]
    #[ignore = "needs one document; run deliberately"]
    fn flat_textures() {
        let Ok(path) = std::env::var("APDF_RENDER_PDF") else {
            eprintln!("set APDF_RENDER_PDF to a document");
            return;
        };
        let page: usize = std::env::var("APDF_RENDER_PAGE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        let bytes = std::fs::read(&path).expect("read the document");
        let list =
            irondocuments::engine::extract_display_list(&bytes, page).expect("a display list");
        #[allow(clippy::type_complexity)]
        let placed: std::collections::HashMap<
            &str,
            (f64, f64, f64, f64, Option<[f64; 4]>),
        > = list
            .ops
            .iter()
            .filter_map(|op| match op {
                RenderOp::Image {
                    name,
                    x,
                    y,
                    w,
                    h,
                    mat,
                    ..
                } => Some((name.as_str(), (*x, *y, *w, *h, *mat))),
                _ => None,
            })
            .collect();
        for t in irondocuments::engine::extract_page_textures(&bytes, page).unwrap_or_default() {
            let n = t.rgba.len() / 4;
            if n == 0 {
                eprintln!("{}: no pixels at all", t.name);
                continue;
            }
            let (mut lo, mut hi) = ([255u8; 4], [0u8; 4]);
            let mut sum = [0u64; 4];
            for p in t.rgba.as_chunks::<4>().0 {
                for k in 0..4 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                    sum[k] += p[k] as u64;
                }
            }
            let mean: Vec<u64> = sum.iter().map(|s| s / n as u64).collect();
            let spread = (0..3).map(|k| hi[k] - lo[k]).max().unwrap_or(0);
            let drawn = placed
                .get(t.name.as_str())
                .map(|(x, y, w, h, mat)| format!("{w:.0}x{h:.0} at ({x:.0},{y:.0}) mat {mat:?}"))
                .unwrap_or_else(|| "not drawn".into());
            // `APDF_TEXTURE_MAP=<name>` prints the decoded pixels as a
            // density map. "What did we actually decode" is not answerable
            // from a mean and a spread: a barcode decoded into noise and one
            // decoded correctly have the same statistics.
            if std::env::var("APDF_TEXTURE_MAP").as_deref() == Ok(t.name.as_str()) {
                let (gw, gh) = (44usize, 26usize);
                eprintln!("  decoded map of {}:", t.name);
                for gy in 0..gh {
                    let mut line = String::new();
                    for gx in 0..gw {
                        let mut total = 0u32;
                        let mut count = 0u32;
                        for j in 0..3 {
                            for i in 0..3 {
                                let x = ((gx as f64 + (i as f64 + 0.5) / 3.0) * t.width as f64
                                    / gw as f64) as usize;
                                let y = ((gy as f64 + (j as f64 + 0.5) / 3.0) * t.height as f64
                                    / gh as f64) as usize;
                                let at = (y.min(t.height as usize - 1) * t.width as usize
                                    + x.min(t.width as usize - 1))
                                    * 4;
                                total += t.rgba[at] as u32
                                    + t.rgba[at + 1] as u32
                                    + t.rgba[at + 2] as u32;
                                count += 3;
                            }
                        }
                        let v = total / count.max(1);
                        line.push(
                            " .:-=+*#%@"
                                .chars()
                                .nth(((255 - v) / 26).min(9) as usize)
                                .unwrap(),
                        );
                    }
                    eprintln!("    {line}");
                }
            }
            if spread <= 2 {
                eprintln!(
                    "FLAT  {}: {}x{}, mean {mean:?}, spread {spread}, {drawn}",
                    t.name, t.width, t.height
                );
            } else {
                eprintln!(
                    "      {}: {}x{}, mean {mean:?}, spread {spread}, {drawn}",
                    t.name, t.width, t.height
                );
            }
        }
    }

    /// What the corpus asks for that this engine still declines.
    ///
    /// Every fix in this file was found by looking at one page. That works
    /// until the obvious pages run out, and then the question is which of the
    /// remaining gaps any real document actually exercises -- a feature the
    /// corpus never asks for is not worth writing, and one it asks for a
    /// thousand times is worth writing before anything else.
    ///
    /// Prints the census totals over a directory of documents, so the next
    /// piece of work is chosen from counts rather than from the last page
    /// somebody happened to open.
    ///
    /// `APDF_CORPUS_PDFS=<dir> [APDF_CORPUS_PAGES=3] cargo test --release
    /// -p irondoc-reader -- --ignored what_the_corpus_declines --nocapture`
    #[test]
    #[ignore = "walks a corpus; run deliberately"]
    fn what_the_corpus_declines() {
        let Ok(root) = std::env::var("APDF_CORPUS_PDFS") else {
            eprintln!("set APDF_CORPUS_PDFS to a directory of documents");
            return;
        };
        let pages: usize = std::env::var("APDF_CORPUS_PAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);
        let documents = documents_under(&root);
        irondocuments::engine::reset_soft_mask_census();
        let mut read = 0usize;
        for path in &documents {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(mut session) = crate::session::Session::open(bytes) else {
                continue;
            };
            read += 1;
            for page in 1..=pages.min(session.page_count()) {
                if page > 1 {
                    session.next_page();
                }
                let _ = session.display_list();
            }
        }
        let c = irondocuments::engine::soft_mask_census();
        eprintln!(
            "{read} of {} documents, {pages} pages each",
            documents.len()
        );
        // Grouped by what a count would mean if it were large: each line is a
        // gap, and the number is how often the corpus walks into it.
        let rows: [(&str, usize); 16] = [
            (
                "soft masks declined for not being /Luminosity",
                c.not_luminosity,
            ),
            ("soft mask ignored at an image", c.mask_ignored_at_image),
            ("soft mask ignored at a form", c.mask_ignored_at_form),
            ("soft mask ignored at a fill", c.mask_ignored_at_fill),
            ("soft mask ignored at a stroke", c.mask_ignored_at_stroke),
            (
                "text ops inside a masked group, painted unmasked",
                c.unmasked_text_ops,
            ),
            (
                "stroke ops inside a masked group, painted unmasked",
                c.unmasked_stroke_ops,
            ),
            ("masked groups abandoned over budget", c.over_budget),
            ("image masks dropped, undecodable", c.image_mask_dropped),
            (
                "dash patterns declined over budget",
                c.dash_declined_over_budget,
            ),
            (
                "dash patterns declined as unwalkable",
                c.dash_declined_zero_entry,
            ),
            ("shadings named but not found", c.shadings_not_found),
            ("Type 3 codes naming no glyph", c.type3_no_name),
            ("Type 3 names with no procedure", c.type3_no_proc),
            ("runs skipped for blank text", c.runs_dropped_blank_text),
            ("glyphs lost with those runs", c.glyphs_dropped_blank_text),
        ];
        let mut rows: Vec<(&str, usize)> = rows.into_iter().filter(|r| r.1 > 0).collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.1));
        eprintln!("-- declined, most frequent first:");
        for (what, n) in &rows {
            eprintln!("  {n:>7}  {what}");
        }
        if rows.is_empty() {
            eprintln!("  nothing: the corpus asks for nothing this engine declines");
        }
        eprintln!("-- for scale:");
        eprintln!(
            "  {:>7}  text runs seen, {} ops emitted",
            c.text_runs_seen, c.text_ops_emitted
        );
        eprintln!("  {:>7}  soft masks seen, {} built", c.seen, c.built);
        eprintln!(
            "  {:>7}  dashed strokes, {} pieces",
            c.strokes_under_a_dash, c.dash_pieces
        );
        eprintln!("  {:>7}  Type 3 glyphs drawn", c.type3_drawn);
        eprintln!("  {:>7}  shadings painted", c.shadings_painted);
    }

    /// Ask a tree of documents how often the soft-mask paths are reached.
    ///
    /// Soft masking is where this project has already shipped a correct change
    /// that moved nothing, because the branch it added never ran. The rule kept
    /// from that is to count first. This counts: how many masks a corpus
    /// contains, how many are thrown away for being drawn with text or an image
    /// rather than fills, and how much text and how many images ride through a
    /// masked group unmasked. A change to either path is worth writing only if
    /// the number beside it is not zero.
    ///
    /// `APDF_CORPUS_PDFS=<dir> [APDF_CORPUS_PAGES=n] cargo test --release
    /// -- --ignored soft_masks_reached`
    #[test]
    #[ignore = "needs a tree of documents; run deliberately"]
    fn soft_masks_reached() {
        let Ok(root) = std::env::var("APDF_CORPUS_PDFS") else {
            eprintln!("set APDF_CORPUS_PDFS to a directory of documents");
            return;
        };
        let pages: usize = std::env::var("APDF_CORPUS_PAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);

        let documents = documents_under(&root);
        let mut with_masks = 0usize;
        for path in &documents {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(mut session) = crate::session::Session::open(bytes) else {
                continue;
            };
            let census = irondocuments::engine::soft_mask_census();
            let before = (census.seen, census.strokes_under_a_dash);
            for page in 1..=pages.min(session.page_count()) {
                if page > 1 {
                    session.next_page();
                }
                let _ = session.display_list();
            }
            let now = irondocuments::engine::soft_mask_census();
            let here = now.seen - before.0;
            let dashes = now.strokes_under_a_dash - before.1;
            if here > 0 || dashes > 0 {
                with_masks += usize::from(here > 0);
                eprintln!(
                    "{}: {here} soft masks, {dashes} dashed strokes",
                    path.display()
                );
            }
        }
        let c = irondocuments::engine::soft_mask_census();
        eprintln!(
            "{} documents, first {pages} pages each; {with_masks} carry a soft mask",
            documents.len()
        );
        eprintln!("  /SMask dictionaries seen:        {}", c.seen);
        eprintln!("    declined, not /Luminosity:     {}", c.not_luminosity);
        eprintln!("    declined, group painted nothing:{}", c.group_empty);
        eprintln!(
            "    declined, group had no fills:  {}",
            c.group_had_no_fills
        );
        eprintln!("      of those, text only:         {}", c.group_text_only);
        eprintln!("      of those, images only:       {}", c.group_image_only);
        eprintln!("    built into regions:            {}", c.built);
        eprintln!("      of those, from images:       {}", c.built_from_images);
        eprintln!("  masked groups composited:        {}", c.groups_masked);
        eprintln!("    abandoned, over budget:        {}", c.over_budget);
        eprintln!("    text ops riding through:       {}", c.unmasked_text_ops);
        eprintln!(
            "    image ops riding through:      {}",
            c.unmasked_image_ops
        );
        eprintln!(
            "    stroke ops riding through:     {}",
            c.unmasked_stroke_ops
        );
        eprintln!(
            "  image /Mask or /SMask abandoned:  {}",
            c.image_mask_dropped
        );
        eprintln!(
            "    of those, CCITT-coded:          {}",
            c.image_mask_dropped_ccitt
        );
        eprintln!(
            "    of those, JBIG2-coded:          {}",
            c.image_mask_dropped_jbig2
        );
        eprintln!(
            "  mask in force but ignored, image: {}",
            c.mask_ignored_at_image
        );
        eprintln!(
            "  mask in force but ignored, form:  {}",
            c.mask_ignored_at_form
        );
        eprintln!(
            "  mask in force but ignored, fill:  {}",
            c.mask_ignored_at_fill
        );
        eprintln!(
            "  mask in force but ignored, stroke:{}",
            c.mask_ignored_at_stroke
        );
        eprintln!(
            "  images under /BM Multiply:        {}",
            c.images_under_multiply
        );
        eprintln!(
            "  images under another blend:       {}",
            c.images_under_other_blend
        );
        eprintln!(
            "  images declined under a text clip:{}",
            c.images_under_text_clip
        );
        eprintln!(
            "  Type 3 text drawn with a stand-in: {} runs, {} glyphs",
            c.type3_runs, c.type3_glyphs
        );
        eprintln!(
            "  Type 3 glyphs drawn {} / no name {} / no procedure {}",
            c.type3_drawn, c.type3_no_name, c.type3_no_proc
        );
        eprintln!(
            "  dash patterns set:                {}",
            c.dash_patterns_set
        );
        eprintln!(
            "  strokes painted while dashed:     {}",
            c.strokes_under_a_dash
        );
        eprintln!(
            "    declined, a zero-length entry:  {}",
            c.dash_declined_zero_entry
        );
        eprintln!(
            "    declined, over the budget:      {}",
            c.dash_declined_over_budget
        );
        eprintln!("    pieces actually emitted:        {}", c.dash_pieces);
        eprintln!("  sh operators reached:             {}", c.shadings_painted);
        eprintln!(
            "    named a shading nobody has:     {}",
            c.shadings_not_found
        );
        eprintln!("    bands they produced:            {}", c.shading_bands);
    }

    /// Report every image in a tree of documents that is drawn faded.
    ///
    /// Constant alpha on an image is invisible to `compare_corpus`: a page
    /// that changes here changes by a few percent of its ink, which is well
    /// inside the noise the threshold already tolerates. So before reading a
    /// sweep as "this change did nothing", ask this whether the corpus
    /// contains a single document that exercises it.
    ///
    /// `APDF_CORPUS_PDFS=<dir> [APDF_CORPUS_PAGES=n] cargo test --release
    /// -- --ignored images_drawn_faded`
    #[test]
    #[ignore = "needs a tree of documents; run deliberately"]
    fn images_drawn_faded() {
        let Ok(root) = std::env::var("APDF_CORPUS_PDFS") else {
            eprintln!("set APDF_CORPUS_PDFS to a directory of documents");
            return;
        };
        let pages: usize = std::env::var("APDF_CORPUS_PAGES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(3);

        let documents = documents_under(&root);
        let (mut faded_images, mut faded_pages) = (0usize, 0usize);
        for path in &documents {
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let Ok(mut session) = crate::session::Session::open(bytes) else {
                continue;
            };
            for page in 1..=pages.min(session.page_count()) {
                if page > 1 {
                    session.next_page();
                }
                let Ok(list) = session.display_list() else {
                    continue;
                };
                let alphas: Vec<f64> = list
                    .ops
                    .iter()
                    .filter_map(|op| match op {
                        RenderOp::Image { alpha, .. } if *alpha < 1.0 => Some(*alpha),
                        _ => None,
                    })
                    .collect();
                if alphas.is_empty() {
                    continue;
                }
                faded_pages += 1;
                faded_images += alphas.len();
                eprintln!("{} p{page}: {alphas:?}", path.display());
            }
        }
        eprintln!(
            "{} documents, first {pages} pages each: {faded_images} faded images on {faded_pages} pages",
            documents.len()
        );
    }

    /// Render a page of any document and report what it took to draw it.
    ///
    /// Ignored by default because it needs a path: run with
    /// `APDF_RENDER_PDF=<file> cargo test -- --ignored render_any`.
    /// The point is to put documents from the wild through the same path the
    /// app uses, where fixtures built here cannot reach.
    #[test]
    #[ignore = "needs a document; run deliberately"]
    fn render_any() {
        let Ok(path) = std::env::var("APDF_RENDER_PDF") else {
            eprintln!("set APDF_RENDER_PDF");
            return;
        };
        let page: usize = std::env::var("APDF_RENDER_PAGE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        let bytes = std::fs::read(&path).expect("read the document");
        let mut session = crate::session::Session::open(bytes).expect("open");
        for _ in 1..page {
            session.next_page();
        }

        let fonts = session.fonts();
        eprintln!("embedded fonts: {}", fonts.len());

        let list = session.display_list().expect("geometry");
        let area = Rect::new(0.0, 0.0, 900.0, 1200.0);
        let mut painter = RecordingPainter::new();
        paint_page(
            &mut painter,
            &list,
            Transform::fit(&list, area, 1.0),
            &[],
            fonts,
        );
        let json = painter.to_json();
        let glyphs = json.matches(r#""op":"image""#).count();
        let fallback = json.matches(r#""op":"text""#).count();
        let fills = json.matches(r#""op":"fill_path""#).count();
        eprintln!(
            "page {page}: {glyphs} glyph masks, {fallback} fallback runs, {fills} vector fills"
        );

        // A page whose recording is empty drew nothing at all. A page of
        // images legitimately has no glyphs, so the check is on the recording
        // rather than on text.
        let ops = json.matches(r#""op":"#).count();
        eprintln!("total recorded ops: {ops}");
        assert!(ops > 1, "the page produced no drawing at all");
    }
}

#[cfg(test)]
mod render_sweep {
    use super::*;

    /// Render page one of every document in a directory and report what each
    /// took to draw. Finds the cases fixtures cannot: producers this code has
    /// never seen, damaged files, fonts that resolve to nothing.
    ///
    /// Reports counts only, never text: a sweep is usually run over documents
    /// that are nobody's business but their owner's.
    ///
    /// `APDF_SWEEP_DIR=<dir> cargo test -- --ignored render_sweep`
    #[test]
    #[ignore = "needs a directory; run deliberately"]
    fn render_sweep() {
        let Ok(dir) = std::env::var("APDF_SWEEP_DIR") else {
            eprintln!("set APDF_SWEEP_DIR");
            return;
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!("cannot read {dir}");
            return;
        };

        let mut files: Vec<std::path::PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("pdf"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort();

        let limit: usize = std::env::var("APDF_SWEEP_LIMIT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(40);

        let mut opened = 0;
        let mut failed = 0;
        let mut with_fallback = 0;
        let mut blank = 0;
        let mut misplaced = 0;

        for path in files.iter().take(limit) {
            let name: String = path
                .file_name()
                .map(|n| n.to_string_lossy().chars().take(38).collect())
                .unwrap_or_default();
            let Ok(bytes) = std::fs::read(path) else {
                continue;
            };
            let mut session = match crate::session::Session::open(bytes) {
                Ok(session) => session,
                Err(why) => {
                    eprintln!("{name:40} OPEN FAILED: {why}");
                    failed += 1;
                    continue;
                }
            };
            opened += 1;

            // Several pages, not only the first. A title page is the least
            // representative page a document has: the tables, figures, maths
            // and footnotes that stress a renderer are all further in.
            let pages = session.page_count();
            let sample: Vec<usize> = [1usize, 2, 5, 11, 23]
                .into_iter()
                .filter(|page| *page <= pages)
                .collect();

            let mut runs_seen = 0usize;
            let mut glyphs_seen = 0usize;
            let mut fell_back = 0usize;
            let mut stray_seen = 0usize;
            let mut measured_seen = 0usize;
            let mut worst_seen = 0.0f32;
            let mut at = 1usize;

            for page in &sample {
                while at < *page {
                    session.next_page();
                    at += 1;
                }
                let Ok(list) = session.display_list() else {
                    continue;
                };
                let area = Rect::new(0.0, 0.0, 900.0, 1200.0);
                let transform = Transform::fit(&list, area, 1.0);
                let mut painter = RecordingPainter::new();
                paint_page(&mut painter, &list, transform, &[], session.fonts());
                let json = painter.to_json();

                runs_seen += list
                    .ops
                    .iter()
                    .filter(|op| matches!(op, RenderOp::Text { .. }))
                    .count();
                glyphs_seen += json.matches(r#""op":"image""#).count();
                fell_back += json.matches(r#""op":"text""#).count();

                let (measured, stray, worst) = super::measure_placement(&session, &list, transform);
                measured_seen += measured;
                stray_seen += stray;
                worst_seen = worst_seen.max(worst);
            }

            if fell_back > 0 {
                with_fallback += 1;
            }
            if runs_seen > 0 && glyphs_seen == 0 {
                blank += 1;
            }
            if stray_seen > 0 {
                misplaced += 1;
            }
            eprintln!(
                "{name:36} pages={:<2} runs={runs_seen:<5} glyphs={glyphs_seen:<6} fallback={fell_back:<3} stray={stray_seen}/{measured_seen} worst={worst_seen:.1}px",
                sample.len()
            );
        }

        eprintln!(
            "\nopened {opened}, failed {failed}, with fallback {with_fallback}, \
             text but no glyphs {blank}, misplaced {misplaced}"
        );
        assert_eq!(failed, 0, "every document should open");
    }
}

#[cfg(test)]
mod fallback_probe {
    use super::*;

    /// Report which runs could not be drawn with glyphs, and why.
    ///
    /// `APDF_RENDER_PDF=<file> cargo test -- --ignored why_fallback`
    #[test]
    #[ignore = "needs a document; run deliberately"]
    fn why_fallback() {
        let Ok(path) = std::env::var("APDF_RENDER_PDF") else {
            return;
        };
        let bytes = std::fs::read(&path).expect("read");
        let mut session = crate::session::Session::open(bytes).expect("open");
        // A document's first page is rarely the interesting one.
        let page: usize = std::env::var("APDF_RENDER_PAGE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1);
        for _ in 1..page {
            session.next_page();
        }
        let fonts = session.fonts();
        let list = session.display_list().expect("geometry");

        for op in &list.ops {
            let RenderOp::Text {
                face: 0,
                text,
                advances,
                codes,
                font,
                size,
                rot,
                ..
            } = op
            else {
                continue;
            };
            let chars: Vec<char> = text.chars().collect();
            let have_face = fonts.font_matrix(font).is_some();
            let aligned = advances.len() == chars.len() && codes.len() == chars.len();

            // How many of the run's non-space characters resolve to a glyph.
            let substituted = fonts.is_substituted(font);
            let mut resolved = 0;
            let mut wanted = 0;
            for (index, ch) in chars.iter().enumerate() {
                if ch.is_whitespace() {
                    continue;
                }
                wanted += 1;
                let code = match substituted {
                    true => *ch as u32,
                    false => codes.get(index).copied().unwrap_or(0),
                };
                if fonts
                    .raster(font, 0, code, Some(*ch), *size, *rot, [0, 0, 0])
                    .is_some()
                {
                    resolved += 1;
                } else {
                    eprintln!("  miss: {font} code={code} U+{:04X}", *ch as u32);
                }
            }
            if have_face && aligned && resolved == wanted && wanted > 0 {
                continue;
            }
            eprintln!(
                "font={font:<32} face={have_face:<5} sub={substituted:<5} chars={:<4} resolved={resolved}/{wanted}",
                chars.len()
            );
        }
    }
}

#[cfg(test)]
mod page_image {
    use super::*;
    use dewey::backend::image_buffer::ImagePainter;

    /// Render a page to an image file, so the output can be looked at and
    /// compared against another renderer rather than counted.
    ///
    /// A count says a glyph was drawn; only a picture says it was drawn in the
    /// right place. Writes a PPM, which needs no encoder.
    ///
    /// `APDF_RENDER_PDF=<file> APDF_IMAGE_OUT=<file.ppm> [APDF_RENDER_PAGE=n]
    /// [APDF_IMAGE_WIDTH=1200] cargo test -- --ignored write_page_image`
    #[test]
    #[ignore = "writes a file; run deliberately"]
    fn write_page_image() {
        let (Ok(path), Ok(out)) = (
            std::env::var("APDF_RENDER_PDF"),
            std::env::var("APDF_IMAGE_OUT"),
        ) else {
            eprintln!("set APDF_RENDER_PDF and APDF_IMAGE_OUT");
            return;
        };
        let page: usize = std::env::var("APDF_RENDER_PAGE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        let width: u32 = std::env::var("APDF_IMAGE_WIDTH")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1200);

        let bytes = std::fs::read(&path).expect("read the document");
        let mut session = crate::session::Session::open(bytes).expect("open");
        for _ in 1..page {
            session.next_page();
        }
        let list = session.display_list().expect("geometry");

        // Fit the page to the requested width, keeping its aspect.
        let scale = width as f32 / list.width.max(1.0) as f32;
        let height = (list.height as f32 * scale).round().max(1.0) as u32;
        let area = Rect::new(0.0, 0.0, width as f32, height as f32);

        let mut painter = ImagePainter::new(width, height);
        let textures = session.textures(width as usize * height as usize);
        paint_page(
            &mut painter,
            &list,
            Transform::fit(&list, area, 1.0),
            &textures,
            session.fonts(),
        );

        // PPM: a header and raw RGB, which every image tool reads.
        let pixels = painter.pixels();
        let mut file = format!("P6\n{width} {height}\n255\n").into_bytes();
        for chunk in pixels.as_chunks::<4>().0 {
            file.extend_from_slice(&over_white(*chunk));
        }
        std::fs::write(&out, &file).expect("write the image");
        eprintln!("wrote {out} ({width}x{height})");
    }

    /// Measure every page of a corpus against a reference renderer.
    ///
    /// A corpus directory holds one subdirectory per document, each with a
    /// `source.txt` naming the file and a `pN.ref.ppm` per page rendered by
    /// the reference. This renders the same pages and reports how far apart
    /// they are, so a change to the engine can be judged against every
    /// document at once instead of the one that prompted it.
    ///
    /// The two rasters are different sizes, so they are reduced to a grid of
    /// ink coverage and compared as distributions: total variation distance,
    /// where 0.03 to 0.05 is antialiasing alone and 0.12 is the line between
    /// a match and a difference worth looking at.
    ///
    /// `APDF_CORPUS=<dir> cargo test --lib -- --ignored compare_corpus`
    ///
    /// A corpus of any size is one long single-threaded walk, so
    /// `APDF_SHARD=k/n` takes every n-th document and the shards can be run
    /// side by side. Sharding by document rather than by page keeps a
    /// document's pages together, which is how the rows read.
    ///
    /// `APDF_LIST=n` sets how many rows each shard prints (30 by default);
    /// `APDF_LIST=100000` prints every page, which is what diffing two runs
    /// against each other needs.
    #[test]
    #[ignore = "needs a rendered corpus; run deliberately"]
    fn compare_corpus() {
        let Ok(root) = std::env::var("APDF_CORPUS") else {
            eprintln!("set APDF_CORPUS to a directory of rendered references");
            return;
        };
        let (shard, shards) = match std::env::var("APDF_SHARD") {
            Ok(spec) => {
                let mut parts = spec.split('/');
                let k: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                let n: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                (k.saturating_sub(1), n.max(1))
            }
            Err(_) => (0, 1),
        };
        let mut entries: Vec<_> = std::fs::read_dir(&root)
            .expect("read the corpus")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        entries.sort();
        let total = entries.len();
        let entries: Vec<_> = entries
            .into_iter()
            .enumerate()
            .filter(|(i, _)| i % shards == shard)
            .map(|(_, p)| p)
            .collect();
        eprintln!(
            "shard {}/{}: {} of {total} documents",
            shard + 1,
            shards,
            entries.len()
        );

        let mut rows: Vec<(f64, f64, f64, String)> = Vec::new();
        let (mut compared, mut matched, mut skipped) = (0usize, 0usize, 0usize);
        for dir in entries {
            let Ok(source) = std::fs::read_to_string(dir.join("source.txt")) else {
                continue;
            };
            let source = source.trim().to_string();
            let Ok(bytes) = std::fs::read(&source) else {
                continue;
            };
            let name = dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            eprintln!("... {name}");
            for page in 1..=8usize {
                let refpath = dir.join(format!("p{page}.ref.ppm"));
                let Some((rw, rh, rpx)) = read_ppm(&refpath) else {
                    continue;
                };
                let Some((ow, oh, opx)) = render_to_rgb(&bytes, page, rw as u32) else {
                    eprintln!("  {name} p{page}: could not render");
                    skipped += 1;
                    continue;
                };
                // A page we render at a wildly different shape is not a
                // rendering difference but a different page box; say so
                // rather than folding it into the score.
                let aspect = (ow as f64 / oh as f64) / (rw as f64 / rh as f64);
                if !(0.97..1.03).contains(&aspect) {
                    eprintln!("  {name} p{page}: aspect {aspect:.3}, not comparable");
                    skipped += 1;
                    continue;
                }
                let ours = ink_grid(ow, oh, &opx);
                let theirs = ink_grid(rw, rh, &rpx);
                let (sa, sb): (f64, f64) = (ours.iter().sum(), theirs.iter().sum());
                // Two pages with next to no ink cannot be told apart by a
                // normalised measure: it divides by almost nothing, so three
                // stray pixels against one score as a total mismatch. The
                // floor is one grid cell of full ink out of 2400 -- less than
                // a single printed digit -- and both sides must be under it,
                // so a page we fail to draw at all is still scored against a
                // reference that has content.
                const BLANK: f64 = 0.5;
                if sa < BLANK && sb < BLANK {
                    skipped += 1;
                    continue;
                }
                let tv = if sa <= 1e-6 || sb <= 1e-6 {
                    1.0
                } else {
                    0.5 * ours
                        .iter()
                        .zip(&theirs)
                        .map(|(a, b)| (a / sa - b / sb).abs())
                        .sum::<f64>()
                };
                let mae = ours
                    .iter()
                    .zip(&theirs)
                    .map(|(a, b)| (a - b).abs())
                    .sum::<f64>()
                    / ours.len() as f64;
                compared += 1;
                if tv <= 0.12 {
                    matched += 1;
                }
                // How much ink we lay down against the reference. The two
                // sums are already here to normalise the score with; printing
                // their ratio costs nothing and answers a question no
                // difference can, because a line that moved and a line that
                // got thinner look identical to a difference and only one of
                // them changes the ink. A page at 0.65 is losing a third of
                // its marks somewhere.
                let ink = sa / sb;
                rows.push((tv, mae, ink, format!("{name} p{page}")));
            }
        }
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        // The worst thirty are what a person reads. Diffing two runs page by
        // page -- which is the only way to tell a change that improved one
        // document from a change that improved one and broke another -- needs
        // all of them, because a page that regresses from 0.01 to 0.05 never
        // enters the top thirty on either side.
        let listed: usize = std::env::var("APDF_LIST")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(30);
        for (tv, mae, ink, what) in rows.iter().take(listed) {
            eprintln!("{tv:.3}  mae {mae:.4}  ink {ink:.2}  {what}");
        }
        eprintln!("compared {compared}, within 0.12: {matched}, not comparable {skipped}");
    }

    /// Render one page of a document to RGB at the given width.
    fn render_to_rgb(bytes: &[u8], page: usize, width: u32) -> Option<(usize, usize, Vec<u8>)> {
        let mut session = crate::session::Session::open(bytes.to_vec()).ok()?;
        for _ in 1..page {
            session.next_page();
        }
        let list = session.display_list().ok()?;
        let scale = width as f32 / list.width.max(1.0) as f32;
        let height = (list.height as f32 * scale).round().max(1.0) as u32;
        let mut painter = ImagePainter::new(width, height);
        let textures = session.textures(width as usize * height as usize);
        paint_page(
            &mut painter,
            &list,
            Transform::fit(&list, Rect::new(0.0, 0.0, width as f32, height as f32), 1.0),
            &textures,
            session.fonts(),
        );
        let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
        for chunk in painter.pixels().as_chunks::<4>().0 {
            rgb.extend_from_slice(&over_white(*chunk));
        }
        Some((width as usize, height as usize, rgb))
    }

    /// Flatten a painted pixel onto white.
    ///
    /// Dropping the alpha instead turns every pixel the page never covered
    /// black, and rounding always leaves some: a page whose height lands on
    /// x.4 gets a black hairline along its bottom edge. On a nearly empty page
    /// that hairline was the only ink either side had, and the comparison
    /// called a blank page a total mismatch. The reference is read out of the
    /// viewer composited over white, so this side has to match.
    fn over_white(p: [u8; 4]) -> [u8; 3] {
        let a = p[3] as u32;
        let mix = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        [mix(p[0]), mix(p[1]), mix(p[2])]
    }

    fn read_ppm(path: &std::path::Path) -> Option<(usize, usize, Vec<u8>)> {
        let bytes = std::fs::read(path).ok()?;
        // "P6", width, height, maxval, then one whitespace byte and the data.
        let mut fields = Vec::new();
        let mut i = 0usize;
        while fields.len() < 4 {
            while bytes.get(i)?.is_ascii_whitespace() {
                i += 1;
            }
            if bytes[i] == b'#' {
                while *bytes.get(i)? != b'\n' {
                    i += 1;
                }
                continue;
            }
            let start = i;
            while !bytes.get(i)?.is_ascii_whitespace() {
                i += 1;
            }
            fields.push(String::from_utf8_lossy(&bytes[start..i]).to_string());
        }
        i += 1;
        let w: usize = fields[1].parse().ok()?;
        let h: usize = fields[2].parse().ok()?;
        Some((w, h, bytes.get(i..i + w * h * 3)?.to_vec()))
    }

    const GRID_W: usize = 60;
    const GRID_H: usize = 40;

    /// Mean ink -- one minus luminance -- per cell of a fixed grid.
    fn ink_grid(w: usize, h: usize, rgb: &[u8]) -> Vec<f64> {
        let mut sums = vec![0.0f64; GRID_W * GRID_H];
        let mut counts = vec![0u32; GRID_W * GRID_H];
        for y in 0..h {
            let gy = y * GRID_H / h;
            for x in 0..w {
                let o = (y * w + x) * 3;
                let lum = (rgb[o] as u32 * 299 + rgb[o + 1] as u32 * 587 + rgb[o + 2] as u32 * 114)
                    / 1000;
                let cell = gy * GRID_W + x * GRID_W / w;
                sums[cell] += (255 - lum) as f64;
                counts[cell] += 1;
            }
        }
        sums.iter()
            .zip(&counts)
            .map(|(s, &n)| if n == 0 { 0.0 } else { s / n as f64 / 255.0 })
            .collect()
    }
}

#[cfg(test)]
/// How many glyph masks a page drew, and how many landed outside the run that
/// asked for them. See `placement::glyphs_land_in_their_run` for why.
fn measure_placement(
    session: &crate::session::Session,
    list: &DisplayList,
    transform: Transform,
) -> (usize, usize, f32) {
    let mut boxes: Vec<(f32, f32, f32, f32)> = Vec::new();
    for op in &list.ops {
        let RenderOp::Text {
            face: 0,
            x,
            y,
            size,
            width,
            rot,
            ..
        } = op
        else {
            continue;
        };
        let origin = transform.point(*x, *y);
        let end = transform.point(x + width * rot.cos(), y + width * rot.sin());
        let pad = (*size as f32 * transform.scale).max(1.0) * 1.6;
        boxes.push((
            origin.x.min(end.x) - pad,
            origin.y.min(end.y) - pad,
            origin.x.max(end.x) + pad,
            origin.y.max(end.y) + pad,
        ));
    }

    let mut painter = RecordingPainter::new();
    paint_page(&mut painter, list, transform, &[], session.fonts());
    let json = painter.to_json();

    let mut total = 0usize;
    let mut stray = 0usize;
    let mut worst = 0.0f32;
    for entry in json.split("{\"op\":\"image\",").skip(1) {
        let field = |name: &str| -> Option<f32> {
            entry
                .split(&format!("\"{name}\":"))
                .nth(1)?
                .split([',', '}'])
                .next()?
                .parse()
                .ok()
        };
        let (Some(x), Some(y), Some(w), Some(h)) = (field("x"), field("y"), field("w"), field("h"))
        else {
            continue;
        };
        total += 1;
        let escape = boxes
            .iter()
            .map(|(left, top, right, bottom)| {
                let dx = (left - x).max(x + w - right).max(0.0);
                let dy = (top - y).max(y + h - bottom).max(0.0);
                dx.max(dy)
            })
            .fold(f32::MAX, f32::min);
        if escape > 0.0 {
            stray += 1;
            worst = worst.max(escape);
        }
    }
    (total, stray, worst)
}

#[cfg(test)]
mod placement {
    use super::*;

    /// Every glyph must land inside the run that asked for it.
    ///
    /// Counting glyphs proves they were drawn; it says nothing about where.
    /// A wrong advance, a wrong baseline or a wrong transform all draw the
    /// right number of glyphs in the wrong place. The document states each
    /// run's origin and width, so the ink can be checked against it.
    ///
    /// `APDF_RENDER_PDF=<file> cargo test -- --ignored glyphs_land_in_their_run`
    #[test]
    #[ignore = "needs a document; run deliberately"]
    fn glyphs_land_in_their_run() {
        let Ok(path) = std::env::var("APDF_RENDER_PDF") else {
            eprintln!("set APDF_RENDER_PDF");
            return;
        };
        let bytes = std::fs::read(&path).expect("read");
        let session = crate::session::Session::open(bytes).expect("open");
        let list = session.display_list().expect("geometry");
        let area = Rect::new(0.0, 0.0, 1000.0, 1300.0);
        let transform = Transform::fit(&list, area, 1.0);

        // Each run's box in screen space, generous vertically: ascenders and
        // descenders reach well past the size, and a mask is padded a pixel.
        let mut boxes: Vec<(f32, f32, f32, f32)> = Vec::new();
        for op in &list.ops {
            let RenderOp::Text {
                face: 0,
                x,
                y,
                size,
                width,
                rot,
                ..
            } = op
            else {
                continue;
            };
            // The run runs along its baseline direction, so its extent is
            // taken from both ends. Skipping rotated runs would leave their
            // glyphs belonging to no box at all, and they would then read as
            // misplaced -- which is what this test first reported.
            let origin = transform.point(*x, *y);
            let end = transform.point(x + width * rot.cos(), y + width * rot.sin());
            let height = (*size as f32 * transform.scale).max(1.0);
            // Generous: ascenders and descenders reach past the size, a mask
            // is padded, and a rotated run needs the margin on both axes.
            let pad_x = height * 1.6;
            let pad_y = height * 1.6;
            boxes.push((
                origin.x.min(end.x) - pad_x,
                origin.y.min(end.y) - pad_y,
                origin.x.max(end.x) + pad_x,
                origin.y.max(end.y) + pad_y,
            ));
        }
        if boxes.is_empty() {
            eprintln!("skipping: no horizontal text on this page");
            return;
        }

        let mut painter = RecordingPainter::new();
        paint_page(&mut painter, &list, transform, &[], session.fonts());
        let json = painter.to_json();

        // Every glyph mask is an image op; the page itself draws none.
        let mut total = 0usize;
        let mut stray = 0usize;
        let mut gross = 0usize;
        let mut worst = 0.0f32;
        for entry in json.split("{\"op\":\"image\",").skip(1) {
            let field = |name: &str| -> Option<f32> {
                entry
                    .split(&format!("\"{name}\":"))
                    .nth(1)?
                    .split([',', '}'])
                    .next()?
                    .parse()
                    .ok()
            };
            let (Some(x), Some(y), Some(w), Some(h)) =
                (field("x"), field("y"), field("w"), field("h"))
            else {
                continue;
            };
            total += 1;
            // How far outside the nearest run this glyph sits. A tall bracket
            // overshooting a heuristic box by a few pixels is not the same
            // defect as a glyph on the wrong side of the page, so the distance
            // is what gets judged.
            let escape = boxes
                .iter()
                .map(|(left, top, right, bottom)| {
                    let dx = (left - x).max(x + w - right).max(0.0);
                    let dy = (top - y).max(y + h - bottom).max(0.0);
                    dx.max(dy)
                })
                .fold(f32::MAX, f32::min);
            if escape > 0.0 {
                stray += 1;
                worst = worst.max(escape);
            }
            if escape > 24.0 {
                gross += 1;
            }
        }

        eprintln!(
            "{total} glyphs, {stray} outside their run, {gross} grossly so, worst {worst:.1}px"
        );
        assert!(total > 0, "no glyphs were drawn");
        // Overshooting a heuristic box by a few pixels is a tall glyph, not a
        // misplacement. Landing a line away from every run is the real defect,
        // and there should be none of it.
        assert_eq!(
            gross, 0,
            "{gross} of {total} glyphs landed far outside any run (worst {worst:.1}px)"
        );
    }
}

#[cfg(test)]
mod recording_glyphs {
    use super::*;

    /// The recording has to carry the glyph masks themselves.
    ///
    /// Every glyph on a page is an image op, and a host that receives only
    /// geometry draws text as a field of empty rectangles -- which is exactly
    /// what the browser did once glyphs became masks, while the desktop, which
    /// paints directly, looked fine. The two surfaces share `paint_page`, so
    /// the recording is the only place that difference can live.
    #[test]
    fn a_recording_carries_its_glyph_masks() {
        let Ok(pdf) = std::fs::read("../../demos/sample.pdf")
            .or_else(|_| std::fs::read("../demos/sample.pdf"))
        else {
            eprintln!("skipping: demos/sample.pdf not present");
            return;
        };
        let session = crate::session::Session::open(pdf).expect("open");
        let list = session.display_list().expect("geometry");
        let area = Rect::new(0.0, 0.0, 900.0, 1200.0);
        let mut painter = RecordingPainter::new();
        paint_page(
            &mut painter,
            &list,
            Transform::fit(&list, area, 1.0),
            &[],
            session.fonts(),
        );
        let json = painter.to_json();

        let images = json.matches(r#""op":"image""#).count();
        let keyed = json.matches(r#""key":""#).count();
        let inlined = json.matches(r#""pixels":""#).count();
        assert!(images > 100, "the page should draw glyphs: {images}");
        assert_eq!(keyed, images, "every glyph should carry a content key");
        assert!(inlined > 0, "the masks themselves must be sent");

        // The point of the key: a page reuses the same letters constantly, so
        // pixels are sent once and referenced after that. Inlining every
        // instance would multiply the recording several times over.
        assert!(
            inlined * 3 < images,
            "{inlined} masks for {images} glyphs -- repeats should reference, not resend"
        );
    }

    /// Sampling averages the pixels it drops rather than picking one.
    ///
    /// Nearest-neighbour on a photograph reduced tenfold is a field of
    /// speckle: every tenth pixel survives and the other ninety-nine
    /// hundredths of the picture is gone. Averaging keeps the colour.
    #[test]
    fn sampling_down_averages_rather_than_picks() {
        // A checkerboard of black and white pixels: any single sample is one
        // or the other, the average is grey.
        let (w, h) = (64u32, 64u32);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let at = (y * w as usize + x) * 4;
                let v = if (x + y) % 2 == 0 { 0 } else { 255 };
                pixels[at] = v;
                pixels[at + 1] = v;
                pixels[at + 2] = v;
                pixels[at + 3] = 255;
            }
        }
        let image = ImageData::new(w, h, &pixels);
        let (out_w, out_h, out) =
            fit_to_draw(&image, Rect::new(0.0, 0.0, 8.0, 8.0), 1.0).expect("should sample down");
        assert_eq!((out_w, out_h), (8, 8));
        for pixel in out.as_chunks::<4>().0 {
            assert!(
                (100..=155).contains(&pixel[0]),
                "a black and white checkerboard averages to grey, got {}",
                pixel[0]
            );
            assert_eq!(pixel[3], 255, "alpha survives");
        }
    }

    /// An image drawn at or near its own size is left alone: sampling it
    /// would only lose detail the host can use.
    #[test]
    fn an_image_drawn_at_its_own_size_is_not_sampled() {
        let pixels = vec![9u8; 32 * 32 * 4];
        let image = ImageData::new(32, 32, &pixels);
        assert!(fit_to_draw(&image, Rect::new(0.0, 0.0, 32.0, 32.0), 1.0).is_none());
        // Nor is it enlarged to fill a bigger slot.
        assert!(fit_to_draw(&image, Rect::new(0.0, 0.0, 90.0, 90.0), 1.0).is_none());
        // A host with more pixels per unit gets more of the image.
        assert!(fit_to_draw(&image, Rect::new(0.0, 0.0, 32.0, 32.0), 0.25).is_some());
    }

    /// An image too large for the bound is sampled to fit it, not dropped.
    ///
    /// This test used to assert the opposite -- that past the bound the host
    /// draws a frame instead -- on the reasoning that "inlining it per frame
    /// would be megabytes of JSON". The reasoning was wrong on both halves.
    /// It is not per frame: pixels go once and every repeat carries the key
    /// alone, which the test below this one has been proving all along. And
    /// the host that was supposed to resolve the image itself is only the
    /// browser; Android and iOS never learned to, so the single image on a
    /// page big enough to trip the bound -- the full-page photograph -- was
    /// the one that never arrived.
    #[test]
    fn an_image_too_large_even_when_sampled_is_sent_smaller() {
        // Drawn as large as it is stored, so the drawn size alone would save
        // nothing and only the bound can decide how big this may be.
        let side = 1400u32; // 1400^2 * 4 bytes is past the inline bound
        let mut painter = RecordingPainter::new();
        let pixels = vec![0u8; (side * side * 4) as usize];
        painter.draw_image(
            Rect::new(0.0, 0.0, side as f32, side as f32),
            &ImageData::new(side, side, &pixels),
        );
        let json = painter.to_json();
        assert!(json.contains(r#""op":"image""#), "its geometry still goes");
        assert!(
            json.contains(r#""pixels":""#),
            "and so do its pixels, at whatever size fits"
        );
        let sent = json
            .split(r#""pixels":""#)
            .nth(1)
            .and_then(|t| t.split('"').next())
            .expect("the pixels field");
        assert!(
            sent.len() / 4 * 3 <= MAX_INLINE_IMAGE_BYTES,
            "sampled to {} bytes, bound is {MAX_INLINE_IMAGE_BYTES}",
            sent.len() / 4 * 3
        );
    }

    /// The same mask twice costs one copy of the pixels.
    #[test]
    fn a_repeated_mask_is_sent_once() {
        let mut painter = RecordingPainter::new();
        let pixels = vec![7u8; 64];
        for _ in 0..5 {
            painter.draw_image(
                Rect::new(0.0, 0.0, 4.0, 4.0),
                &ImageData::new(4, 4, &pixels),
            );
        }
        let json = painter.to_json();
        assert_eq!(json.matches(r#""op":"image""#).count(), 5);
        assert_eq!(
            json.matches(r#""pixels":""#).count(),
            1,
            "the mask should be sent once and referenced after that"
        );
    }
}

#[cfg(test)]
mod recording_size {
    use super::*;

    #[test]
    #[ignore = "diagnostic"]
    fn report_recording_size() {
        let Ok(path) = std::env::var("APDF_RENDER_PDF") else {
            return;
        };
        let bytes = std::fs::read(&path).expect("read");
        let session = crate::session::Session::open(bytes).expect("open");
        let list = session.display_list().expect("geometry");
        let area = Rect::new(0.0, 0.0, 900.0, 1200.0);
        let mut painter = RecordingPainter::new();
        paint_page(
            &mut painter,
            &list,
            Transform::fit(&list, area, 1.0),
            &[],
            session.fonts(),
        );
        let json = painter.to_json();
        eprintln!(
            "recording {} KiB, {} glyphs, {} masks inlined",
            json.len() / 1024,
            json.matches(r#""op":"image""#).count(),
            json.matches(r#""pixels":""#).count()
        );
    }
}

#[cfg(test)]
mod ligature_probe {
    use super::*;

    #[test]
    #[ignore]
    fn unresolved_codes() {
        let path = std::env::var("APDF_RENDER_PDF").unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let session = crate::session::Session::open(bytes).unwrap();
        let list = session.display_list().unwrap();
        let fonts = session.fonts();
        let mut missing: std::collections::BTreeMap<(String, u32, char), usize> =
            Default::default();
        for op in &list.ops {
            let RenderOp::Text {
                face: 0,
                text,
                codes,
                font,
                ..
            } = op
            else {
                continue;
            };
            for (ch, code) in text.chars().zip(codes.iter()) {
                if ch.is_whitespace() {
                    continue;
                }
                if fonts.resolve(font, 0, *code, Some(ch)).is_none() {
                    *missing.entry((font.clone(), *code, ch)).or_default() += 1;
                }
            }
        }
        for ((font, code, ch), n) in &missing {
            eprintln!("{font}: code {code} ({ch:?}) x{n}");
        }
        eprintln!("{} distinct unresolved", missing.len());
        for op in &list.ops {
            let RenderOp::Text {
                face: 0,
                text,
                codes,
                advances,
                ..
            } = op
            else {
                continue;
            };
            if text.contains("cient") || text.contains("erent") {
                eprintln!("text: {text:?}");
                eprintln!("codes: {:?}", &codes[..codes.len().min(30)]);
                eprintln!("advs: {:?}", &advances[..advances.len().min(30)]);
                break;
            }
        }
    }
}
