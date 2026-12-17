// SPDX-License-Identifier: AGPL-3.0-or-later
//! Table reconstruction from ruling lines and whitespace-aligned positioned text.
//!
//! Deterministic, local, and zero-dependency. Two complementary passes run per
//! page:
//! 1. **Ruled / booktabs pass:** anchors on groups of horizontal rules sharing
//!    a horizontal extent, using full-height vertical rules when present (ignoring
//!    short cell-highlight edges) and whitespace projection otherwise.
//! 2. **Borderless / semi-bordered pass:** scans remaining unconsumed text for
//!    whitespace-aligned columnar bands (including single-rule header-underlined,
//!    shaded-header-only, spanning-header, and fully borderless tables, even
//!    inside one column of a two-column page), while rejecting two-column prose,
//!    bulleted/numbered lists, bibliographies, dot-leader TOCs, and numbered
//!    equations.
//!
//! Emits GitHub-flavored Markdown tables plus a structured form with per-table
//! bounding boxes for citation.

use crate::engine::{PageGraphics, Seg};
use crate::{PdfPage, TextBlock};
use serde::{Deserialize, Serialize};

/// A reconstructed table.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub page_number: usize,
    pub rows: usize,
    pub cols: usize,
    /// Bounding box [left, bottom, right, top] in PDF points.
    pub bbox: [f64; 4],
    /// Row-major cell text.
    pub cells: Vec<Vec<String>>,
}

#[derive(Clone, Copy)]
struct Region {
    x_left: f64,
    x_right: f64,
    y_top: f64,
    y_bottom: f64,
}

/// Cluster scalar values within `tol`, returning cluster means (sorted).
fn cluster(values: &mut [f64], tol: f64) -> Vec<f64> {
    if values.is_empty() {
        return Vec::new();
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<(f64, usize)> = vec![(values[0], 1)];
    let mut last = values[0];
    for &v in &values[1..] {
        if (v - last).abs() <= tol {
            let c = out.last_mut().unwrap();
            c.0 += v;
            c.1 += 1;
        } else {
            out.push((v, 1));
        }
        last = v;
    }
    out.into_iter().map(|(s, c)| s / c as f64).collect()
}

/// Detect tables across all pages.
pub fn detect_tables(graphics: &[PageGraphics], pages: &[PdfPage]) -> Vec<Table> {
    let mut out = Vec::new();
    for g in graphics {
        if let Some(page) = pages.get(g.page_number.saturating_sub(1)) {
            detect_page_tables(g, page, &mut out);
        }
    }
    out
}

/// Group horizontal rules sharing a horizontal extent into table regions.
fn find_regions(h_lines: &[Seg]) -> Vec<Region> {
    use std::collections::HashMap;
    // Signature = rounded (x0, x1) so the top/mid/bottom rules of one table
    // (which share width) land in the same bucket.
    let mut groups: HashMap<(i64, i64), Vec<Seg>> = HashMap::new();
    for s in h_lines {
        let key = ((s.x0 / 8.0).round() as i64, (s.x1 / 8.0).round() as i64);
        groups.entry(key).or_default().push(*s);
    }
    let mut regions = Vec::new();
    for (_, segs) in groups {
        let mut ys: Vec<f64> = segs.iter().map(|s| s.y0).collect();
        let uy = cluster(&mut ys, 3.0);
        if uy.len() < 2 {
            continue; // need at least two rules to bound a table
        }
        let x_left = segs.iter().map(|s| s.x0).fold(f64::INFINITY, f64::min);
        let x_right = segs.iter().map(|s| s.x1).fold(f64::NEG_INFINITY, f64::max);
        let y_top = *uy.last().unwrap();
        let y_bottom = *uy.first().unwrap();
        if x_right - x_left < 40.0 || y_top - y_bottom < 4.0 {
            continue;
        }
        regions.push(Region {
            x_left,
            x_right,
            y_top,
            y_bottom,
        });
    }
    regions
}

fn detect_page_tables(g: &PageGraphics, page: &PdfPage, out: &mut Vec<Table>) {
    let start_len = out.len();
    let regions = find_regions(&g.h_lines);
    let debug = std::env::var("APDF_DEBUG").is_ok();
    if debug && !regions.is_empty() {
        eprintln!("DEBUG page {}: {} regions", g.page_number, regions.len());
    }
    for region in regions {
        // Fragments inside the region.
        let frags: Vec<&TextBlock> = page
            .text_content
            .iter()
            .filter(|f| {
                let cx = f.x + f.width / 2.0;
                let cy = f.y + f.height / 2.0;
                cx >= region.x_left - 2.0
                    && cx <= region.x_right + 2.0
                    && cy >= region.y_bottom - 2.0
                    && cy <= region.y_top + 2.0
            })
            .collect();
        if frags.len() < 4 {
            continue;
        }

        let all_rows = cluster_rows(&frags);

        // A caption ("Table N", "Figure N") or a large vertical empty band inside
        // the region separates stacked tables that happen to share horizontal rule
        // widths; split there and drop caption rows.
        for group in split_into_table_groups(all_rows) {
            if group.len() < 2 {
                continue;
            }
            let median_font = median_font_size(&group);
            let data_rows: Vec<Vec<&TextBlock>> =
                group.iter().filter(|r| r.len() >= 2).cloned().collect();
            let cols = match columns_from_vlines(&g.v_lines, &region) {
                Some(ranges) => Columns {
                    ranges,
                    panel_split: None,
                },
                None => infer_columns(&data_rows, &region, median_font),
            };
            if debug {
                eprintln!(
                    "DEBUG  region x[{:.0},{:.0}] group rows={} data={} cols={} panel={:?}",
                    region.x_left,
                    region.x_right,
                    group.len(),
                    data_rows.len(),
                    cols.ranges.len(),
                    cols.panel_split
                );
            }
            if cols.ranges.len() < 2 {
                continue;
            }

            // Side-by-side panels: split at a much-wider-than-typical gap.
            if let Some(sx) = cols.panel_split {
                let left: Vec<(f64, f64)> =
                    cols.ranges.iter().copied().filter(|c| c.1 <= sx).collect();
                let right: Vec<(f64, f64)> =
                    cols.ranges.iter().copied().filter(|c| c.0 >= sx).collect();
                if left.len() >= 2 && right.len() >= 2 {
                    if let Some(t) = assemble(g.page_number, &region, &group, &left) {
                        out.push(t);
                    }
                    if let Some(t) = assemble(g.page_number, &region, &group, &right) {
                        out.push(t);
                    }
                    continue;
                }
            }
            if let Some(t) = assemble(g.page_number, &region, &group, &cols.ranges) {
                out.push(t);
            }
        }
    }

    // Second pass: reconstruct borderless and semi-bordered tables from any
    // text not already claimed by a ruled table on this page.
    detect_borderless_page_tables(g, page, start_len, out);

    // Order tables on this page top-to-bottom, then left-to-right.
    out[start_len..].sort_by(|a, b| {
        b.bbox[3]
            .partial_cmp(&a.bbox[3])
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.bbox[0]
                    .partial_cmp(&b.bbox[0])
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
}

/// True if a row's joined text is a table/figure caption.
fn is_caption(row: &[&TextBlock]) -> bool {
    let mut text = String::new();
    for f in row {
        text.push_str(f.text.trim());
        text.push(' ');
    }
    let t = text.trim().to_ascii_lowercase();
    let starts = t.starts_with("table ")
        || t.starts_with("figure ")
        || t.starts_with("fig. ")
        || t.starts_with("fig ");
    starts
        && t.split_whitespace()
            .nth(1)
            .map(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
            .unwrap_or(false)
}

/// Split a region's rows into table groups at caption boundaries or large
/// vertical empty bands (so two same-width tables stacked on one page do not
/// merge across the empty space between them).
fn split_into_table_groups(rows: Vec<Vec<&TextBlock>>) -> Vec<Vec<Vec<&TextBlock>>> {
    let median_font = median_font_size(&rows);
    let max_empty_gap = (median_font * 5.0).max(55.0);
    let row_y =
        |r: &[&TextBlock]| -> f64 { r.iter().map(|f| f.y).sum::<f64>() / r.len().max(1) as f64 };

    let mut groups = Vec::new();
    let mut current: Vec<Vec<&TextBlock>> = Vec::new();
    for row in rows {
        if is_caption(&row) {
            if !current.is_empty() {
                groups.push(std::mem::take(&mut current));
            }
            // caption itself is dropped
            continue;
        }
        if let Some(prev) = current.last()
            && (row_y(prev) - row_y(&row)).abs() > max_empty_gap
        {
            groups.push(std::mem::take(&mut current));
        }
        current.push(row);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

fn median_font_size(rows: &[Vec<&TextBlock>]) -> f64 {
    let mut sizes: Vec<f64> = rows.iter().flatten().map(|f| f.font_size).collect();
    if sizes.is_empty() {
        return 10.0;
    }
    sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    sizes[sizes.len() / 2].max(4.0)
}

/// Cluster fragments into rows by baseline; returns rows top-to-bottom.
fn cluster_rows<'a>(frags: &[&'a TextBlock]) -> Vec<Vec<&'a TextBlock>> {
    let mut sizes: Vec<f64> = frags.iter().map(|f| f.font_size).collect();
    sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sizes.get(sizes.len() / 2).copied().unwrap_or(10.0).max(4.0);
    let tol = (median * 0.6).max(3.0);

    let mut sorted: Vec<&TextBlock> = frags.to_vec();
    sorted.sort_by(|a, b| b.y.partial_cmp(&a.y).unwrap_or(std::cmp::Ordering::Equal));

    let mut rows: Vec<Vec<&TextBlock>> = Vec::new();
    let mut cur_y = f64::NAN;
    for f in sorted {
        if rows.is_empty() || (cur_y - f.y).abs() > tol {
            rows.push(vec![f]);
            cur_y = f.y;
        } else {
            rows.last_mut().unwrap().push(f);
        }
    }
    for row in rows.iter_mut() {
        row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
    }
    rows
}

/// Inferred column ranges plus an optional side-by-side panel split x.
struct Columns {
    ranges: Vec<(f64, f64)>,
    panel_split: Option<f64>,
}

/// Column boundaries from vertical rules inside the region, if enough exist.
///
/// Only vertical rules whose merged vertical coverage spans at least 65% of the
/// table height count as column dividers — short vertical edges from single-cell
/// background fills (e.g. `\cellcolor` highlights) are ignored so they never
/// corrupt column inference on booktabs or semi-bordered tables.
fn columns_from_vlines(v_lines: &[Seg], region: &Region) -> Option<Vec<(f64, f64)>> {
    let region_h = (region.y_top - region.y_bottom).max(1.0);
    let mut clipped: Vec<(f64, f64, f64)> = v_lines
        .iter()
        .filter_map(|s| {
            if s.x0 < region.x_left - 2.0 || s.x0 > region.x_right + 2.0 {
                return None;
            }
            let lo = s.y0.min(s.y1).max(region.y_bottom);
            let hi = s.y0.max(s.y1).min(region.y_top);
            if hi <= lo {
                return None;
            }
            Some((s.x0, lo, hi))
        })
        .collect();
    if clipped.is_empty() {
        return None;
    }
    clipped.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    // Cluster by x within 3 pt and compute merged vertical coverage per cluster.
    let mut bounds: Vec<f64> = Vec::new();
    let mut idx = 0;
    while idx < clipped.len() {
        let mut sum_x = clipped[idx].0;
        let mut count = 1usize;
        let mut last_x = clipped[idx].0;
        let mut intervals = vec![(clipped[idx].1, clipped[idx].2)];
        idx += 1;
        while idx < clipped.len() && (clipped[idx].0 - last_x).abs() <= 3.0 {
            sum_x += clipped[idx].0;
            count += 1;
            last_x = clipped[idx].0;
            intervals.push((clipped[idx].1, clipped[idx].2));
            idx += 1;
        }
        intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut covered = 0.0f64;
        let mut cur_lo = intervals[0].0;
        let mut cur_hi = intervals[0].1;
        for &(lo, hi) in &intervals[1..] {
            if lo <= cur_hi + 2.0 {
                cur_hi = cur_hi.max(hi);
            } else {
                covered += cur_hi - cur_lo;
                cur_lo = lo;
                cur_hi = hi;
            }
        }
        covered += cur_hi - cur_lo;
        if covered >= region_h * 0.65 {
            bounds.push(sum_x / count as f64);
        }
    }

    if bounds.len() < 3 {
        return None; // need >= 2 columns
    }
    Some(bounds.windows(2).map(|w| (w[0], w[1])).collect())
}

/// Infer column boundaries from vertical whitespace shared across data rows.
///
/// Only data rows (>= 2 fragments) are sampled, and a gap must be *entirely*
/// empty across them — this keeps a wide header/note from closing a real
/// column gap, and avoids spurious splits in dense tables.
fn infer_columns(rows: &[Vec<&TextBlock>], region: &Region, median_font: f64) -> Columns {
    let empty = Columns {
        ranges: Vec::new(),
        panel_split: None,
    };
    if rows.is_empty() {
        return empty;
    }
    let step = 1.0;
    let min_gap = (median_font * 0.4).max(3.0);

    // Sample coverage across the region width.
    let mut x = region.x_left;
    let mut samples: Vec<(f64, usize)> = Vec::new();
    while x <= region.x_right {
        let cov = rows
            .iter()
            .filter(|row| row.iter().any(|f| x >= f.x && x <= f.x + f.width))
            .count();
        samples.push((x, cov));
        x += step;
    }

    // A gap is a run that is entirely empty across data rows.
    let mut gaps: Vec<(f64, f64)> = Vec::new();
    let mut run_start: Option<f64> = None;
    for &(sx, cov) in &samples {
        if cov == 0 {
            run_start.get_or_insert(sx);
        } else if let Some(start) = run_start.take()
            && sx - start >= min_gap
        {
            gaps.push((start, sx));
        }
    }
    if let Some(start) = run_start.take() {
        gaps.push((start, region.x_right));
    }

    // Leading/trailing gaps trim the content bounds; internal gaps split columns.
    let content_left = gaps
        .first()
        .filter(|g| g.0 <= region.x_left + 1.0)
        .map(|g| g.1)
        .unwrap_or(region.x_left);
    let content_right = gaps
        .last()
        .filter(|g| g.1 >= region.x_right - 1.0)
        .map(|g| g.0)
        .unwrap_or(region.x_right);

    let internal_gaps: Vec<(f64, f64)> = gaps
        .iter()
        .copied()
        .filter(|g| g.0 > region.x_left + 1.0 && g.1 < region.x_right - 1.0)
        .collect();

    // Detect a panel separator: an internal gap dramatically wider than the
    // others (side-by-side sub-tables share rows but not columns).
    let panel_split = if internal_gaps.len() >= 2 {
        let mut widths: Vec<f64> = internal_gaps.iter().map(|g| g.1 - g.0).collect();
        let (max_i, &max_w) = widths
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .unwrap();
        widths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = widths[widths.len() / 2];
        if max_w >= median * 2.5 && max_w >= 18.0 {
            let g = internal_gaps[max_i];
            Some((g.0 + g.1) / 2.0)
        } else {
            None
        }
    } else {
        None
    };

    let mut cuts = vec![content_left];
    cuts.extend(internal_gaps.iter().map(|g| (g.0 + g.1) / 2.0));
    cuts.push(content_right);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 1.0);
    if cuts.len() < 3 {
        return empty;
    }
    Columns {
        ranges: cuts.windows(2).map(|w| (w[0], w[1])).collect(),
        panel_split,
    }
}

fn assemble(
    page_number: usize,
    region: &Region,
    rows: &[Vec<&TextBlock>],
    cols: &[(f64, f64)],
) -> Option<Table> {
    let n_cols = cols.len();
    let mut cells: Vec<Vec<String>> = Vec::with_capacity(rows.len());
    for row in rows {
        let mut cell_row = vec![String::new(); n_cols];
        for f in row {
            let cx = f.x + f.width / 2.0;
            // Assign to the column whose range contains the center; if none,
            // snap to the nearest column so right/left-aligned text isn't lost.
            let ci = cols
                .iter()
                .position(|c| cx >= c.0 - 2.0 && cx <= c.1 + 2.0)
                .or_else(|| {
                    cols.iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            let da = ((a.0 + a.1) / 2.0 - cx).abs();
                            let db = ((b.0 + b.1) / 2.0 - cx).abs();
                            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .map(|(i, _)| i)
                });
            if let Some(ci) = ci {
                let cell = &mut cell_row[ci];
                if !cell.is_empty() && !cell.ends_with(' ') {
                    cell.push(' ');
                }
                cell.push_str(f.text.trim());
            }
        }
        cells.push(cell_row);
    }

    // Drop fully-empty rows.
    cells.retain(|r| r.iter().any(|c| !c.trim().is_empty()));
    if cells.len() < 2 {
        return None;
    }

    // Drop columns that are empty in every row.
    let keep: Vec<usize> = (0..n_cols)
        .filter(|&c| cells.iter().any(|r| !r[c].trim().is_empty()))
        .collect();
    if keep.len() < 2 {
        return None;
    }
    if keep.len() != n_cols {
        for r in cells.iter_mut() {
            *r = keep.iter().map(|&c| std::mem::take(&mut r[c])).collect();
        }
    }
    let final_cols = keep.len();

    // Must look tabular: at least two rows with two or more populated columns.
    let tabular_rows = cells
        .iter()
        .filter(|r| r.iter().filter(|c| !c.trim().is_empty()).count() >= 2)
        .count();
    if tabular_rows < 2 {
        return None;
    }

    // Reject pure non-alphanumeric symbol grids (e.g. stacked math operators
    // caught between horizontal fraction bars).
    let non_empty_count = cells
        .iter()
        .flatten()
        .filter(|c| !c.trim().is_empty())
        .count();
    let non_alnum_count = cells
        .iter()
        .flatten()
        .filter(|c| !c.trim().is_empty() && !c.chars().any(char::is_alphanumeric))
        .count();
    if non_empty_count > 0 && (non_alnum_count as f64 / non_empty_count as f64) >= 0.50 {
        return None;
    }

    // Bbox from the group's actual fragment extents.
    let mut left = f64::INFINITY;
    let mut right = f64::NEG_INFINITY;
    let mut bottom = f64::INFINITY;
    let mut top = f64::NEG_INFINITY;
    for f in rows.iter().flatten() {
        left = left.min(f.x);
        right = right.max(f.x + f.width);
        bottom = bottom.min(f.y);
        top = top.max(f.y + f.height);
    }
    if !left.is_finite() {
        left = region.x_left;
        right = region.x_right;
        bottom = region.y_bottom;
        top = region.y_top;
    }

    Some(Table {
        page_number,
        rows: cells.len(),
        cols: final_cols,
        bbox: [left, bottom, right, top],
        cells,
    })
}

// ============================================================================
// Borderless and semi-bordered table reconstruction
// ============================================================================

struct RowSpan<'a> {
    x0: f64,
    x1: f64,
    text: String,
    frags: Vec<&'a TextBlock>,
}

struct BorderlessRow<'a> {
    y: f64,
    y_bottom: f64,
    y_top: f64,
    font_size: f64,
    spans: Vec<RowSpan<'a>>,
    all_frags: Vec<&'a TextBlock>,
}

impl BorderlessRow<'_> {
    fn x_left(&self) -> f64 {
        self.spans.first().map(|s| s.x0).unwrap_or(f64::INFINITY)
    }

    fn x_right(&self) -> f64 {
        self.spans.last().map(|s| s.x1).unwrap_or(f64::NEG_INFINITY)
    }

    fn joined_text(&self) -> String {
        self.spans
            .iter()
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

struct CandidateBand<'a> {
    rows: Vec<BorderlessRow<'a>>,
    has_caption_anchor: bool,
}

fn frag_inside_any(f: &TextBlock, tables: &[Table]) -> bool {
    let cx = f.x + f.width / 2.0;
    let cy = f.y + f.height / 2.0;
    tables.iter().any(|t| {
        cx >= t.bbox[0] - 2.0
            && cx <= t.bbox[2] + 2.0
            && cy >= t.bbox[1] - 2.0
            && cy <= t.bbox[3] + 2.0
    })
}

fn bboxes_overlap(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a[0] < b[2] - 2.0 && a[2] > b[0] + 2.0 && a[1] < b[3] - 2.0 && a[3] > b[1] + 2.0
}

fn detect_borderless_page_tables(
    g: &PageGraphics,
    page: &PdfPage,
    start_len: usize,
    out: &mut Vec<Table>,
) {
    let unclaimed = |existing: &[Table]| -> Vec<&TextBlock> {
        page.text_content
            .iter()
            .filter(|f| !f.reference && !f.text.trim().is_empty() && !frag_inside_any(f, existing))
            .collect()
    };

    let frags = unclaimed(&out[start_len..]);
    if frags.len() < 4 {
        return;
    }

    let split_x = find_page_column_split(&frags, page.width);

    // Pass 1: full-width scan (handles single-column pages and full-width
    // borderless tables sitting across a two-column page, while trimming an
    // adjacent 1-column prose side when a table sits inside one page column).
    extract_borderless_from_frags(g, page, &frags, split_x, start_len, out);

    // Pass 2: if the remaining text exhibits a two-column page layout, scan
    // each column independently so a borderless table embedded inside one
    // column of a two-column paper is recovered even when right-column prose
    // broke its vertical continuity during the full-width pass.
    let remaining = unclaimed(&out[start_len..]);
    if let Some(split_x) = find_page_column_split(&remaining, page.width) {
        let left: Vec<&TextBlock> = remaining
            .iter()
            .copied()
            .filter(|f| f.x + f.width / 2.0 < split_x)
            .collect();
        let right: Vec<&TextBlock> = remaining
            .iter()
            .copied()
            .filter(|f| f.x + f.width / 2.0 >= split_x)
            .collect();
        if left.len() >= 4 {
            extract_borderless_from_frags(g, page, &left, None, start_len, out);
        }
        if right.len() >= 4 {
            extract_borderless_from_frags(g, page, &right, None, start_len, out);
        }
    }
}

/// Detect whether `frags` form a two-column page layout split by a vertical
/// gutter near the middle of the page.
fn find_page_column_split(frags: &[&TextBlock], page_width: f64) -> Option<f64> {
    if frags.len() < 12 || page_width <= 0.0 {
        return None;
    }
    let min_gap = (page_width * 0.03).max(14.0);
    let mut intervals: Vec<(f64, f64)> = frags
        .iter()
        .filter(|f| f.width < page_width * 0.52)
        .map(|f| (f.x, f.x + f.width))
        .collect();
    if intervals.len() < 10 {
        return None;
    }
    intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut cover_end = intervals[0].1;
    let mut best: Option<(f64, f64)> = None;
    for &(x0, x1) in &intervals[1..] {
        if x0 > cover_end + min_gap {
            let split = (cover_end + x0) / 2.0;
            if split >= page_width * 0.30 && split <= page_width * 0.70 {
                let gap = x0 - cover_end;
                if best.is_none_or(|(g, _)| gap > g) {
                    best = Some((gap, split));
                }
            }
        }
        cover_end = cover_end.max(x1);
    }

    let (_, split) = best?;
    let left = frags.iter().filter(|f| f.x + f.width / 2.0 < split).count();
    let right = frags.len() - left;
    let min_side = ((frags.len() as f64 * 0.15).ceil() as usize).max(4);
    (left >= min_side && right >= min_side).then_some(split)
}

fn build_borderless_rows<'a>(frags: &[&'a TextBlock]) -> Vec<BorderlessRow<'a>> {
    if frags.is_empty() {
        return Vec::new();
    }
    let mut sizes: Vec<f64> = frags.iter().map(|f| f.font_size).collect();
    sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sizes[sizes.len() / 2].max(4.0);
    let tol = (median * 0.5).max(2.5);

    let mut sorted: Vec<&TextBlock> = frags.to_vec();
    sorted.sort_by(|a, b| {
        b.y.partial_cmp(&a.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    let mut raw_rows: Vec<Vec<&TextBlock>> = Vec::new();
    let mut cur_y = f64::NAN;
    for f in sorted {
        if raw_rows.is_empty() || (cur_y - f.y).abs() > tol {
            raw_rows.push(vec![f]);
            cur_y = f.y;
        } else {
            raw_rows.last_mut().unwrap().push(f);
        }
    }

    let mut out = Vec::with_capacity(raw_rows.len());
    for mut row in raw_rows {
        row.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
        let mut row_sizes: Vec<f64> = row.iter().map(|f| f.font_size).collect();
        row_sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let row_font = row_sizes[row_sizes.len() / 2].max(4.0);
        // Merge fragments separated by normal inter-word spaces into a single
        // cell span while keeping column-width gaps (>= 0.75 em) distinct.
        let word_gap = (row_font * 0.75).max(5.5);

        let mut spans: Vec<RowSpan<'a>> = Vec::new();
        for &f in &row {
            let trimmed = f.text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let fx1 = f.x + f.width.max(0.0);
            if let Some(last) = spans.last_mut() {
                let gap = f.x - last.x1;
                if gap <= word_gap {
                    if gap > row_font * 0.18
                        && !last.text.ends_with(' ')
                        && !f.text.starts_with(' ')
                    {
                        last.text.push(' ');
                    }
                    last.text.push_str(trimmed);
                    last.x1 = last.x1.max(fx1);
                    last.frags.push(f);
                    continue;
                }
            }
            spans.push(RowSpan {
                x0: f.x,
                x1: fx1,
                text: trimmed.to_string(),
                frags: vec![f],
            });
        }
        if spans.is_empty() {
            continue;
        }
        let y_mean = row.iter().map(|f| f.y).sum::<f64>() / row.len() as f64;
        let y_bottom = row.iter().map(|f| f.y).fold(f64::INFINITY, f64::min);
        let y_top = row
            .iter()
            .map(|f| f.y + f.height)
            .fold(f64::NEG_INFINITY, f64::max);
        out.push(BorderlessRow {
            y: y_mean,
            y_bottom,
            y_top,
            font_size: row_font,
            spans,
            all_frags: row,
        });
    }
    out
}

fn is_table_caption_text(text: &str) -> bool {
    let t = text.trim().to_ascii_lowercase();
    t.starts_with("table ")
        && t.split_whitespace()
            .nth(1)
            .is_some_and(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
}

fn is_any_caption_row(row: &BorderlessRow<'_>) -> bool {
    let t = row.joined_text().trim().to_ascii_lowercase();
    let starts = t.starts_with("table ")
        || t.starts_with("figure ")
        || t.starts_with("fig. ")
        || t.starts_with("fig ");
    starts
        && t.split_whitespace()
            .nth(1)
            .is_some_and(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
}

fn segment_bands<'a>(rows: Vec<BorderlessRow<'a>>, page_width: f64) -> Vec<CandidateBand<'a>> {
    let mut bands: Vec<CandidateBand<'a>> = Vec::new();
    let mut current: Vec<BorderlessRow<'a>> = Vec::new();
    let mut cur_caption_above = false;
    let mut pending_caption_y: Option<f64> = None;

    let flush = |current: &mut Vec<BorderlessRow<'a>>,
                 caption_above: &mut bool,
                 caption_below: bool,
                 bands: &mut Vec<CandidateBand<'a>>| {
        // Trim any trailing single-span row that wasn't followed by a multi-span row.
        while current.last().is_some_and(|r| r.spans.len() < 2) {
            current.pop();
        }
        if !current.is_empty() {
            bands.push(CandidateBand {
                rows: std::mem::take(current),
                has_caption_anchor: *caption_above || caption_below,
            });
        }
        *caption_above = false;
    };

    for row in rows {
        if is_any_caption_row(&row) {
            let is_tbl = is_table_caption_text(&row.joined_text());
            let near_prev = is_tbl
                && current
                    .last()
                    .is_some_and(|prev| (prev.y - row.y).abs() <= (row.font_size * 4.0).max(36.0));
            flush(&mut current, &mut cur_caption_above, near_prev, &mut bands);
            pending_caption_y = is_tbl.then_some(row.y);
            continue;
        }

        // A 2-span bulleted/numbered list row never belongs inside a borderless
        // table (e.g. bullet takeaways immediately following a summary table).
        if row.spans.len() == 2
            && is_list_or_citation_marker(&row.spans[0].text)
            && (row.spans[0].text.trim() != "-"
                || row.spans[1].text.split_whitespace().count() >= 2)
        {
            flush(&mut current, &mut cur_caption_above, false, &mut bands);
            continue;
        }

        let multi = row.spans.len() >= 2;
        if current.is_empty() {
            if multi {
                cur_caption_above = pending_caption_y
                    .is_some_and(|cy| (cy - row.y).abs() <= (row.font_size * 4.0).max(36.0));
                pending_caption_y = None;
                current.push(row);
            } else {
                // Single-span prose/heading clears a stale table caption once we move past it.
                if pending_caption_y
                    .is_some_and(|cy| (cy - row.y).abs() > (row.font_size * 3.5).max(32.0))
                {
                    pending_caption_y = None;
                }
            }
            continue;
        }

        // Check vertical continuity against the band built so far.
        let prev = current.last().unwrap();
        let dy = prev.y - row.y;
        let max_step = if current.len() >= 2 {
            let mut steps: Vec<f64> = current
                .windows(2)
                .map(|w| (w[0].y - w[1].y).max(1.0))
                .collect();
            steps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let med = steps[steps.len() / 2];
            (med * 2.2).max(row.font_size * 2.8)
        } else {
            (row.font_size * 3.0).max(28.0)
        };

        let band_left = current
            .iter()
            .map(BorderlessRow::x_left)
            .fold(f64::INFINITY, f64::min);
        let band_right = current
            .iter()
            .map(BorderlessRow::x_right)
            .fold(f64::NEG_INFINITY, f64::max);
        let overlaps_x = row.x_right() > band_left - 8.0 && row.x_left() < band_right + 8.0;

        if dy > max_step || !overlaps_x {
            flush(&mut current, &mut cur_caption_above, false, &mut bands);
            if multi {
                current.push(row);
            }
            continue;
        }

        if multi {
            current.push(row);
        } else {
            // Allow at most one compact internal single-span subheader/continuation
            // row inside a band (never two in a row, never a wide prose line).
            let span = &row.spans[0];
            let prev_was_single = prev.spans.len() < 2;
            let span_width = span.x1 - span.x0;
            let looks_like_prose =
                span.text.len() > 55 || (page_width > 0.0 && span_width > page_width * 0.65);
            if !prev_was_single && !looks_like_prose {
                current.push(row);
            } else {
                flush(&mut current, &mut cur_caption_above, false, &mut bands);
            }
        }
    }
    flush(&mut current, &mut cur_caption_above, false, &mut bands);
    bands
}

fn band_has_rule_anchor(
    h_lines: &[Seg],
    x_left: f64,
    x_right: f64,
    y_bottom: f64,
    y_top: f64,
    median_font: f64,
) -> bool {
    let band_w = (x_right - x_left).max(1.0);
    let pad_y = (median_font * 1.5).max(14.0);
    h_lines.iter().any(|s| {
        let overlap = s.x1.min(x_right + 12.0) - s.x0.max(x_left - 12.0);
        overlap >= band_w * 0.45 && s.y0 >= y_bottom - pad_y && s.y0 <= y_top + pad_y
    })
}

/// Infer column boundaries over merged `RowSpan` extents inside a borderless band.
fn infer_borderless_columns(
    rows: &[&BorderlessRow<'_>],
    region: &Region,
    median_font: f64,
) -> Columns {
    let empty = Columns {
        ranges: Vec::new(),
        panel_split: None,
    };
    if rows.len() < 2 {
        return empty;
    }
    let min_gap = (median_font * 0.5).max(4.0);

    let find_with_max_cov = |max_cov: usize| -> Columns {
        let mut x = region.x_left;
        let mut samples: Vec<(f64, usize)> = Vec::new();
        while x <= region.x_right {
            let cov = rows
                .iter()
                .filter(|row| row.spans.iter().any(|s| x >= s.x0 - 0.5 && x <= s.x1 + 0.5))
                .count();
            samples.push((x, cov));
            x += 1.0;
        }

        let mut gaps: Vec<(f64, f64)> = Vec::new();
        let mut run_start: Option<f64> = None;
        for &(sx, cov) in &samples {
            if cov <= max_cov {
                run_start.get_or_insert(sx);
            } else if let Some(start) = run_start.take()
                && sx - start >= min_gap
            {
                gaps.push((start, sx));
            }
        }
        if let Some(start) = run_start.take() {
            gaps.push((start, region.x_right));
        }

        let content_left = gaps
            .first()
            .filter(|g| g.0 <= region.x_left + 1.0)
            .map(|g| g.1)
            .unwrap_or(region.x_left);
        let content_right = gaps
            .last()
            .filter(|g| g.1 >= region.x_right - 1.0)
            .map(|g| g.0)
            .unwrap_or(region.x_right);

        let internal_gaps: Vec<(f64, f64)> = gaps
            .iter()
            .copied()
            .filter(|g| g.0 > region.x_left + 1.0 && g.1 < region.x_right - 1.0)
            .collect();

        let panel_split = if internal_gaps.len() >= 2 {
            let mut widths: Vec<f64> = internal_gaps.iter().map(|g| g.1 - g.0).collect();
            let (max_i, &max_w) = widths
                .iter()
                .enumerate()
                .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
                .unwrap();
            widths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let median = widths[widths.len() / 2];
            if max_w >= median * 2.5 && max_w >= 18.0 {
                let g = internal_gaps[max_i];
                Some((g.0 + g.1) / 2.0)
            } else {
                None
            }
        } else {
            None
        };

        let mut cuts = vec![content_left];
        cuts.extend(internal_gaps.iter().map(|g| (g.0 + g.1) / 2.0));
        cuts.push(content_right);
        cuts.dedup_by(|a, b| (*a - *b).abs() < 1.0);
        if cuts.len() < 3 {
            return Columns {
                ranges: Vec::new(),
                panel_split: None,
            };
        }
        Columns {
            ranges: cuts.windows(2).map(|w| (w[0], w[1])).collect(),
            panel_split,
        }
    };

    // Strict empty gutters first; if a spanning super-header row bridges one
    // gutter in a 4+ row band, allow at most 1 row of overlap.
    let strict = find_with_max_cov(0);
    if strict.ranges.len() >= 2 {
        return strict;
    }
    if rows.len() >= 4 {
        return find_with_max_cov(1);
    }
    empty
}

fn extract_borderless_from_frags(
    g: &PageGraphics,
    page: &PdfPage,
    frags: &[&TextBlock],
    page_col_split: Option<f64>,
    start_len: usize,
    out: &mut Vec<Table>,
) {
    let rows = build_borderless_rows(frags);
    if rows.len() < 2 {
        return;
    }
    let bands = segment_bands(rows, page.width);
    for band in bands {
        evaluate_borderless_band(g, page, &band, page_col_split, start_len, out);
    }
}

/// True when a single column range holds wide wrapped body prose (e.g. the
/// adjacent prose column beside an embedded table in a two-column paper).
fn single_column_looks_like_prose(rows: &[BorderlessRow<'_>], col: (f64, f64)) -> bool {
    let mut texts: Vec<String> = Vec::new();
    for row in rows {
        let joined: String = row
            .spans
            .iter()
            .filter(|s| {
                let cx = (s.x0 + s.x1) / 2.0;
                cx >= col.0 - 2.0 && cx <= col.1 + 2.0
            })
            .map(|s| s.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let t = joined.trim();
        if !t.is_empty() {
            texts.push(t.to_string());
        }
    }
    if texts.is_empty() {
        return false;
    }
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let avg_words = refs
        .iter()
        .map(|s| s.split_whitespace().count())
        .sum::<usize>() as f64
        / refs.len() as f64;
    let avg_chars =
        refs.iter().map(|s| s.chars().count()).sum::<usize>() as f64 / refs.len() as f64;
    avg_words >= 4.5 || avg_chars >= 28.0 || column_wrap_ratio(&refs) >= 0.40
}

fn evaluate_borderless_band(
    g: &PageGraphics,
    page: &PdfPage,
    band: &CandidateBand<'_>,
    page_col_split: Option<f64>,
    start_len: usize,
    out: &mut Vec<Table>,
) {
    let multi_rows: Vec<&BorderlessRow<'_>> =
        band.rows.iter().filter(|r| r.spans.len() >= 2).collect();
    if multi_rows.len() < 2 {
        return;
    }

    let x_left = band
        .rows
        .iter()
        .map(BorderlessRow::x_left)
        .fold(f64::INFINITY, f64::min);
    let x_right = band
        .rows
        .iter()
        .map(BorderlessRow::x_right)
        .fold(f64::NEG_INFINITY, f64::max);
    let y_bottom = band
        .rows
        .iter()
        .map(|r| r.y_bottom)
        .fold(f64::INFINITY, f64::min);
    let y_top = band
        .rows
        .iter()
        .map(|r| r.y_top)
        .fold(f64::NEG_INFINITY, f64::max);
    if x_right - x_left < 30.0 || y_top - y_bottom < 8.0 {
        return;
    }

    let mut font_sizes: Vec<f64> = band.rows.iter().map(|r| r.font_size).collect();
    font_sizes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_font = font_sizes[font_sizes.len() / 2].max(4.0);

    let has_rule = band_has_rule_anchor(&g.h_lines, x_left, x_right, y_bottom, y_top, median_font);
    let anchored = has_rule || band.has_caption_anchor;
    let min_rows = if anchored { 2 } else { 3 };
    if multi_rows.len() < min_rows {
        return;
    }

    let region = Region {
        x_left,
        x_right,
        y_top,
        y_bottom,
    };
    let cols = infer_borderless_columns(&multi_rows, &region, median_font);
    if cols.ranges.len() < 2 {
        return;
    }

    // On a two-column page, if a table inside one column was grouped across the
    // page gutter with a single adjacent prose column, trim that prose column
    // so only the genuine multi-column table is assembled.
    let mut ranges = cols.ranges;
    if let Some(split_x) = page_col_split {
        let left: Vec<(f64, f64)> = ranges
            .iter()
            .copied()
            .filter(|c| (c.0 + c.1) / 2.0 < split_x)
            .collect();
        let right: Vec<(f64, f64)> = ranges
            .iter()
            .copied()
            .filter(|c| (c.0 + c.1) / 2.0 >= split_x)
            .collect();
        if left.len() >= 2
            && right.len() == 1
            && single_column_looks_like_prose(&band.rows, right[0])
        {
            ranges = left;
        } else if right.len() >= 2
            && left.len() == 1
            && single_column_looks_like_prose(&band.rows, left[0])
        {
            ranges = right;
        }
    }

    let col_sets: Vec<Vec<(f64, f64)>> = if let Some(sx) = cols.panel_split {
        let left: Vec<(f64, f64)> = ranges.iter().copied().filter(|c| c.1 <= sx).collect();
        let right: Vec<(f64, f64)> = ranges.iter().copied().filter(|c| c.0 >= sx).collect();
        if left.len() >= 2 && right.len() >= 2 {
            vec![left, right]
        } else {
            vec![ranges]
        }
    } else {
        vec![ranges]
    };

    for col_ranges in col_sets {
        if let Some(table) = validate_and_assemble_borderless(
            g.page_number,
            page.width,
            &band.rows,
            &col_ranges,
            median_font,
            anchored,
            min_rows,
        ) && !out[start_len..]
            .iter()
            .any(|existing| bboxes_overlap(&existing.bbox, &table.bbox))
        {
            out.push(table);
        }
    }
}

fn validate_and_assemble_borderless(
    page_number: usize,
    page_width: f64,
    rows: &[BorderlessRow<'_>],
    cols: &[(f64, f64)],
    median_font: f64,
    anchored: bool,
    min_rows: usize,
) -> Option<Table> {
    let raw_rows: Vec<Vec<&TextBlock>> = rows
        .iter()
        .map(|r| {
            r.all_frags
                .iter()
                .copied()
                .filter(|f| {
                    let cx = f.x + f.width / 2.0;
                    cx >= cols.first().map(|c| c.0).unwrap_or(0.0) - 4.0
                        && cx <= cols.last().map(|c| c.1).unwrap_or(0.0) + 4.0
                })
                .collect()
        })
        .collect();
    let region = Region {
        x_left: cols.first()?.0,
        x_right: cols.last()?.1,
        y_bottom: rows
            .iter()
            .map(|r| r.y_bottom)
            .fold(f64::INFINITY, f64::min),
        y_top: rows
            .iter()
            .map(|r| r.y_top)
            .fold(f64::NEG_INFINITY, f64::max),
    };

    let table = assemble(page_number, &region, &raw_rows, cols)?;
    if table.rows < min_rows || table.cols < 2 {
        return None;
    }
    let tabular_rows = table
        .cells
        .iter()
        .filter(|r| r.iter().filter(|c| !c.trim().is_empty()).count() >= 2)
        .count();
    if tabular_rows < min_rows {
        return None;
    }

    // Font-size consistency across body rows (excluding optional larger header).
    if rows.len() >= 3 {
        let body_fonts: Vec<f64> = rows[1..].iter().map(|r| r.font_size).collect();
        let min_f = body_fonts.iter().copied().fold(f64::INFINITY, f64::min);
        let max_f = body_fonts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if min_f > 0.0 && max_f / min_f > 1.8 {
            return None;
        }
    }

    // Cell fill density.
    let total_cells = table.rows * table.cols;
    let filled_cells = table
        .cells
        .iter()
        .flatten()
        .filter(|c| !c.trim().is_empty())
        .count();
    if (filled_cells as f64 / total_cells as f64) < 0.45 {
        return None;
    }

    // Gate A: Reject 2-column bulleted/numbered lists and bibliographies.
    if table.cols == 2 {
        let col0: Vec<&str> = table
            .cells
            .iter()
            .map(|r| r[0].trim())
            .filter(|s| !s.is_empty())
            .collect();
        let marker_hits = col0
            .iter()
            .filter(|s| is_list_or_citation_marker(s))
            .count();
        if !col0.is_empty() && (marker_hits as f64 / col0.len() as f64) >= 0.60 {
            return None;
        }
    }

    // Gate B: Reject dot-leader tables of contents.
    let leader_rows = table
        .cells
        .iter()
        .filter(|r| r.iter().any(|c| contains_dot_leader(c)))
        .count();
    if (leader_rows as f64 / table.rows as f64) >= 0.40 {
        return None;
    }

    // Gate D: Reject pure-symbol / math-operator grids, displayed equations/fractions,
    // and equation-number layouts.
    let non_empty: Vec<&str> = table
        .cells
        .iter()
        .flatten()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let non_alnum = non_empty
        .iter()
        .filter(|s| !s.chars().any(char::is_alphanumeric))
        .count();
    if !non_empty.is_empty() && (non_alnum as f64 / non_empty.len() as f64) >= 0.50 {
        return None;
    }
    if looks_like_math_expression_grid(&table, rows, median_font) {
        return None;
    }
    if table.cols == 2 {
        let col1: Vec<&str> = table
            .cells
            .iter()
            .map(|r| r[1].trim())
            .filter(|s| !s.is_empty())
            .collect();
        let eq_nums = col1.iter().filter(|s| is_equation_number(s)).count();
        if !col1.is_empty() && (eq_nums as f64 / col1.len() as f64) >= 0.60 {
            return None;
        }
    }

    // Gate C: Reject two-column body prose when unanchored by a rule or caption.
    if table.cols == 2 && !anchored && looks_like_two_column_prose(&table, cols, page_width) {
        return None;
    }

    // Gate E: Column rail alignment coherence (left, right, or center rail).
    if !anchored && !columns_have_rail_coherence(rows, cols, median_font) {
        return None;
    }

    Some(table)
}

fn is_list_or_citation_marker(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.len() > 8 {
        return false;
    }
    // Bullet characters.
    if matches!(
        t,
        "•" | "◦"
            | "▪"
            | "▫"
            | "■"
            | "□"
            | "●"
            | "○"
            | "-"
            | "–"
            | "—"
            | "*"
            | "·"
            | ">"
            | "»"
    ) {
        return true;
    }
    // Bracketed citation like `[1]`, `[12]`.
    if let Some(inner) = t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        return !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit());
    }
    // Parenthesized marker like `(1)`, `(a)`, `(iv)`.
    if let Some(inner) = t.strip_prefix('(').and_then(|x| x.strip_suffix(')')) {
        return !inner.is_empty()
            && inner.len() <= 4
            && (inner.chars().all(|c| c.is_ascii_digit())
                || inner.chars().all(|c| c.is_ascii_alphabetic()));
    }
    // Suffixed ordered marker or pseudocode line number like `1.`, `2)`, `6:`, `a.`.
    if let Some(inner) = t
        .strip_suffix('.')
        .or_else(|| t.strip_suffix(')'))
        .or_else(|| t.strip_suffix(':'))
    {
        return !inner.is_empty()
            && inner.len() <= 4
            && (inner.chars().all(|c| c.is_ascii_digit())
                || (inner.len() == 1 && inner.chars().all(|c| c.is_ascii_alphabetic())));
    }
    false
}

/// True when a borderless candidate is actually a displayed mathematical
/// derivation, stacked fraction, or integral expression rather than a data table.
fn looks_like_math_expression_grid(
    table: &Table,
    rows: &[BorderlessRow<'_>],
    median_font: f64,
) -> bool {
    let non_empty: Vec<&str> = table
        .cells
        .iter()
        .flatten()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if non_empty.is_empty() {
        return true;
    }

    // 1. Undecoded Symbol/Math glyphs (`U+FFFD`) spread across cells.
    let replacement_cells = non_empty.iter().filter(|s| s.contains('\u{FFFD}')).count();
    if (replacement_cells as f64 / non_empty.len() as f64) >= 0.25 {
        return true;
    }

    // 2. Algebraic equation / operator rows (`=`, `+`, `←`, `→`, `∑`, `∫`).
    let math_rows = table
        .cells
        .iter()
        .filter(|row| {
            row.iter().any(|c| {
                let t = c.trim();
                t == "="
                    || t.contains(" = ")
                    || t.ends_with(" =")
                    || t.starts_with("= ")
                    || t.contains(" + ")
                    || t.contains('←')
                    || t.contains('→')
                    || t.contains('∑')
                    || t.contains('∫')
                    || t.contains("dxdy")
            })
        })
        .count();
    let numeric_cells = non_empty
        .iter()
        .filter(|s| {
            let digits = s.chars().filter(|c| c.is_ascii_digit()).count();
            digits > 0
                && s.chars().all(|c| {
                    c.is_ascii_digit()
                        || matches!(c, '.' | ',' | '%' | '$' | '€' | '£' | '-' | '+' | ' ')
                })
        })
        .count();
    let numeric_ratio = numeric_cells as f64 / non_empty.len() as f64;
    if (math_rows as f64 / table.rows as f64) >= 0.35 && numeric_ratio < 0.40 {
        return true;
    }

    // 3. Sub-line stacked fraction/integral limits: very tight baseline steps
    //    paired with sparse interleaved empty cells.
    let total_cells = table.rows * table.cols;
    let empty_ratio = 1.0 - (non_empty.len() as f64 / total_cells.max(1) as f64);
    let min_dy = rows
        .windows(2)
        .map(|w| (w[0].y - w[1].y).abs())
        .fold(f64::INFINITY, f64::min);
    min_dy < median_font * 0.80 && empty_ratio >= 0.25 && numeric_ratio < 0.40
}

fn is_equation_number(s: &str) -> bool {
    let t = s.trim();
    let Some(inner) = t.strip_prefix('(').and_then(|x| x.strip_suffix(')')) else {
        return false;
    };
    !inner.is_empty()
        && inner.len() <= 8
        && inner.chars().any(|c| c.is_ascii_digit())
        && inner
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '-' || c.is_ascii_alphabetic())
}

fn contains_dot_leader(s: &str) -> bool {
    s.contains("...") || s.contains(". . .") || s.contains("___") || s.contains("···")
}

fn is_tabular_value(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.contains('@') || t.contains("://") {
        return false;
    }
    let words = t.split_whitespace().count();
    let starts_numeric = t.chars().next().is_some_and(|c| {
        c.is_ascii_digit()
            || matches!(
                c,
                '$' | '€' | '£' | '¥' | '+' | '-' | '.' | '(' | '~' | '<' | '>'
            )
    });
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    if starts_numeric && digits > 0 && words <= 3 && t.len() <= 24 {
        return true;
    }
    // Short categorical / status / boolean / unit codes (e.g. "Yes", "N/A", "Pass").
    words <= 2 && t.len() <= 16 && !t.ends_with(',') && !t.ends_with(';')
}

fn column_wrap_ratio(cells: &[&str]) -> f64 {
    if cells.len() < 2 {
        return 0.0;
    }
    let mut pairs = 0usize;
    let mut wraps = 0usize;
    for w in cells.windows(2) {
        let a = w[0].trim();
        let b = w[1].trim();
        if a.is_empty() || b.is_empty() {
            continue;
        }
        pairs += 1;
        let a_ends_open = a.chars().last().is_some_and(|c| {
            c.is_ascii_lowercase() || c == ',' || c == '-' || c == ';' || c == ':'
        });
        let b_starts_lower = b.chars().next().is_some_and(|c| c.is_ascii_lowercase());
        if a_ends_open && b_starts_lower && a.split_whitespace().count() >= 3 {
            wraps += 1;
        }
    }
    if pairs == 0 {
        0.0
    } else {
        wraps as f64 / pairs as f64
    }
}

fn looks_like_two_column_prose(table: &Table, cols: &[(f64, f64)], page_width: f64) -> bool {
    let col0: Vec<&str> = table
        .cells
        .iter()
        .map(|r| r[0].trim())
        .filter(|s| !s.is_empty())
        .collect();
    let col1: Vec<&str> = table
        .cells
        .iter()
        .map(|r| r[1].trim())
        .filter(|s| !s.is_empty())
        .collect();
    if col0.is_empty() || col1.is_empty() {
        return true;
    }

    let avg_words = |v: &[&str]| -> f64 {
        v.iter()
            .map(|s| s.split_whitespace().count())
            .sum::<usize>() as f64
            / v.len() as f64
    };
    let avg_chars = |v: &[&str]| -> f64 {
        v.iter().map(|s| s.chars().count()).sum::<usize>() as f64 / v.len() as f64
    };

    let w0 = avg_words(&col0);
    let w1 = avg_words(&col1);
    let c0 = avg_chars(&col0);
    let c1 = avg_chars(&col1);
    let wrap0 = column_wrap_ratio(&col0);
    let wrap1 = column_wrap_ratio(&col1);

    // 1. Both columns consist of long prose-sized lines.
    if (w0 >= 5.0 && w1 >= 5.0) || (c0 >= 32.0 && c1 >= 32.0) {
        return true;
    }
    // 2. Both columns wrap mid-sentence from row to row.
    if wrap0 >= 0.35 && wrap1 >= 0.35 {
        return true;
    }
    // 3. Unanchored 2-column tables must have at least one compact/tabular column
    //    (either short keys/labels on the left or compact/numeric values on the
    //    right). Two parallel columns of multi-word addresses, affiliations, or
    //    paragraphs are layout columns, not a table.
    let body_col1 = if col1.len() > 1 { &col1[1..] } else { &col1 };
    let val_ratio = body_col1.iter().filter(|s| is_tabular_value(s)).count() as f64
        / body_col1.len().max(1) as f64;
    let col0_compact = w0 <= 3.0 && c0 <= 24.0;
    let col1_tabular = val_ratio >= 0.50 || (w1 <= 2.5 && c1 <= 18.0);
    if !col0_compact && !col1_tabular {
        return true;
    }

    // 4. Band spans most of the page with a central gutter and non-value right column.
    if page_width > 0.0 && cols.len() == 2 {
        let gutter_x = (cols[0].1 + cols[1].0) / 2.0;
        let band_span = cols[1].1 - cols[0].0;
        let central_gutter = gutter_x >= page_width * 0.35 && gutter_x <= page_width * 0.65;
        if central_gutter
            && band_span >= page_width * 0.72
            && c0 >= 24.0
            && c1 >= 24.0
            && val_ratio < 0.5
        {
            return true;
        }
    }
    false
}

/// Check that populated cells in each column snap to a consistent left, right,
/// or center alignment rail (or occupy a narrow fixed column).
fn columns_have_rail_coherence(
    rows: &[BorderlessRow<'_>],
    cols: &[(f64, f64)],
    median_font: f64,
) -> bool {
    let tol = (median_font * 0.9).max(8.0);
    let narrow_col = (median_font * 6.0).max(55.0);
    let mut coherent = 0usize;

    for &(c0, c1) in cols {
        let mut extents: Vec<(f64, f64)> = Vec::new();
        for row in rows {
            let mut min_x = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            for span in &row.spans {
                let cx = (span.x0 + span.x1) / 2.0;
                if cx >= c0 - 2.0 && cx <= c1 + 2.0 {
                    min_x = min_x.min(span.x0);
                    max_x = max_x.max(span.x1);
                }
            }
            if min_x.is_finite() {
                extents.push((min_x, max_x));
            }
        }
        if extents.len() < 2 {
            continue;
        }
        if c1 - c0 <= narrow_col {
            coherent += 1;
            continue;
        }
        let best_cluster_frac = |vals: &[f64]| -> f64 {
            let mut best = 0usize;
            for &anchor in vals {
                let cnt = vals.iter().filter(|&&v| (v - anchor).abs() <= tol).count();
                best = best.max(cnt);
            }
            best as f64 / vals.len() as f64
        };
        let lefts: Vec<f64> = extents.iter().map(|e| e.0).collect();
        let rights: Vec<f64> = extents.iter().map(|e| e.1).collect();
        let centers: Vec<f64> = extents.iter().map(|e| (e.0 + e.1) / 2.0).collect();
        let best = best_cluster_frac(&lefts)
            .max(best_cluster_frac(&rights))
            .max(best_cluster_frac(&centers));
        if best >= 0.60 {
            coherent += 1;
        }
    }

    coherent >= cols.len().saturating_sub(1).max(2)
}

/// Render tables as GitHub-flavored Markdown.
pub fn to_markdown(tables: &[Table]) -> String {
    let mut out = String::new();
    for (i, t) in tables.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!(
            "<!-- table: page {} ({}x{}) -->\n",
            t.page_number, t.rows, t.cols
        ));
        out.push_str(&render_one(t));
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn render_one(t: &Table) -> String {
    if t.cells.is_empty() {
        return String::new();
    }
    let escape = |c: &str| c.replace('|', "\\|").replace('\n', " ");
    let mut s = String::new();
    let header = &t.cells[0];
    s.push_str("| ");
    s.push_str(
        &header
            .iter()
            .map(|c| escape(c))
            .collect::<Vec<_>>()
            .join(" | "),
    );
    s.push_str(" |\n| ");
    s.push_str(&vec!["---"; t.cols].join(" | "));
    s.push_str(" |\n");
    for row in &t.cells[1..] {
        s.push_str("| ");
        s.push_str(
            &row.iter()
                .map(|c| escape(c))
                .collect::<Vec<_>>()
                .join(" | "),
        );
        s.push_str(" |\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(t: &str, x: f64, y: f64) -> TextBlock {
        TextBlock {
            reference: false,
            text: t.into(),
            x,
            y,
            width: 10.0,
            height: 8.0,
            font_size: 8.0,
            font_name: "F".into(),
            page_number: 1,
        }
    }

    #[test]
    fn cluster_groups_within_tol() {
        let mut v = vec![10.0, 10.5, 50.0, 50.2, 90.0];
        let c = cluster(&mut v, 3.0);
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn booktabs_table_columns_from_text() {
        // Horizontal rules only (booktabs): top/mid/bottom at y=40,24,0, x 0..120.
        let g = PageGraphics {
            page_number: 1,
            width: 200.0,
            height: 200.0,
            h_lines: vec![
                Seg {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 120.0,
                    y1: 0.0,
                },
                Seg {
                    x0: 0.0,
                    y0: 24.0,
                    x1: 120.0,
                    y1: 24.0,
                },
                Seg {
                    x0: 0.0,
                    y0: 40.0,
                    x1: 120.0,
                    y1: 40.0,
                },
            ],
            v_lines: vec![],
        };
        // Two columns with a clear gap at x~30..70; two body rows + header.
        let page = PdfPage {
            index: 0,
            width: 200.0,
            height: 200.0,
            text_content: vec![
                mk("Name", 5.0, 30.0),
                mk("Score", 80.0, 30.0),
                mk("Alice", 5.0, 14.0),
                mk("90", 80.0, 14.0),
                mk("Bob", 5.0, 4.0),
                mk("75", 80.0, 4.0),
            ],
        };
        let mut out = Vec::new();
        detect_page_tables(&g, &page, &mut out);
        assert_eq!(out.len(), 1, "expected one table");
        let t = &out[0];
        assert_eq!(t.cols, 2);
        assert!(t.rows >= 3, "rows = {}", t.rows);
        assert_eq!(t.cells[0][0], "Name");
        assert_eq!(t.cells[0][1], "Score");
        assert_eq!(t.cells[2][1], "75");
    }

    #[test]
    fn splits_side_by_side_panels() {
        // Two 2-column panels separated by a wide whitespace corridor.
        let g = PageGraphics {
            page_number: 1,
            width: 400.0,
            height: 200.0,
            h_lines: vec![
                Seg {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 360.0,
                    y1: 0.0,
                },
                Seg {
                    x0: 0.0,
                    y0: 20.0,
                    x1: 360.0,
                    y1: 20.0,
                },
                Seg {
                    x0: 0.0,
                    y0: 40.0,
                    x1: 360.0,
                    y1: 40.0,
                },
            ],
            v_lines: vec![],
        };
        // Left panel cols ~ x 10 and 60; right panel cols ~ x 250 and 300.
        let mut frags = Vec::new();
        for (r, y) in [(0usize, 30.0), (1, 14.0), (2, 4.0)] {
            frags.push(mk(&format!("a{r}"), 10.0, y));
            frags.push(mk(&format!("b{r}"), 60.0, y));
            frags.push(mk(&format!("c{r}"), 250.0, y));
            frags.push(mk(&format!("d{r}"), 300.0, y));
        }
        let page = PdfPage {
            index: 0,
            width: 400.0,
            height: 200.0,
            text_content: frags,
        };
        let mut out = Vec::new();
        detect_page_tables(&g, &page, &mut out);
        assert_eq!(out.len(), 2, "expected two side-by-side tables");
        assert!(out.iter().all(|t| t.cols == 2));
    }

    #[test]
    fn fully_bordered_uses_vlines() {
        let g = PageGraphics {
            page_number: 1,
            width: 200.0,
            height: 200.0,
            h_lines: vec![
                Seg {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 100.0,
                    y1: 0.0,
                },
                Seg {
                    x0: 0.0,
                    y0: 20.0,
                    x1: 100.0,
                    y1: 20.0,
                },
                Seg {
                    x0: 0.0,
                    y0: 40.0,
                    x1: 100.0,
                    y1: 40.0,
                },
            ],
            v_lines: vec![
                Seg {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 0.0,
                    y1: 40.0,
                },
                Seg {
                    x0: 50.0,
                    y0: 0.0,
                    x1: 50.0,
                    y1: 40.0,
                },
                Seg {
                    x0: 100.0,
                    y0: 0.0,
                    x1: 100.0,
                    y1: 40.0,
                },
            ],
        };
        let page = PdfPage {
            index: 0,
            width: 200.0,
            height: 200.0,
            text_content: vec![
                mk("A", 10.0, 28.0),
                mk("B", 60.0, 28.0),
                mk("C", 10.0, 8.0),
                mk("D", 60.0, 8.0),
            ],
        };
        let mut out = Vec::new();
        detect_page_tables(&g, &page, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].rows, out[0].cols), (2, 2));
        assert_eq!(out[0].cells[0][0], "A");
        assert_eq!(out[0].cells[1][1], "D");
    }

    fn mk_sized(t: &str, x: f64, y: f64, width: f64, font_size: f64) -> TextBlock {
        TextBlock {
            reference: false,
            text: t.into(),
            x,
            y,
            width,
            height: font_size,
            font_size,
            font_name: "Helvetica".into(),
            page_number: 1,
        }
    }

    #[test]
    fn borderless_financial_table_reconstructed_without_rules() {
        let g = PageGraphics {
            page_number: 1,
            width: 612.0,
            height: 792.0,
            h_lines: vec![],
            v_lines: vec![],
        };
        let page = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![
                mk_sized(
                    "Quarterly operating results across core regions are summarized below.",
                    72.0,
                    720.0,
                    420.0,
                    11.0,
                ),
                mk_sized("Region", 72.0, 680.0, 40.0, 10.0),
                mk_sized("Q1", 210.0, 680.0, 16.0, 10.0),
                mk_sized("Q2", 290.0, 680.0, 16.0, 10.0),
                mk_sized("YoY", 370.0, 680.0, 22.0, 10.0),
                mk_sized("North America", 72.0, 664.0, 75.0, 10.0),
                mk_sized("$4.2M", 200.0, 664.0, 32.0, 10.0),
                mk_sized("$4.8M", 280.0, 664.0, 32.0, 10.0),
                mk_sized("+14%", 366.0, 664.0, 28.0, 10.0),
                mk_sized("EMEA", 72.0, 648.0, 34.0, 10.0),
                mk_sized("$2.9M", 200.0, 648.0, 32.0, 10.0),
                mk_sized("$3.1M", 280.0, 648.0, 32.0, 10.0),
                mk_sized("+7%", 370.0, 648.0, 22.0, 10.0),
                mk_sized("APAC", 72.0, 632.0, 32.0, 10.0),
                mk_sized("$1.8M", 200.0, 632.0, 32.0, 10.0),
                mk_sized("$2.2M", 280.0, 632.0, 32.0, 10.0),
                mk_sized("+22%", 366.0, 632.0, 28.0, 10.0),
                mk_sized(
                    "All figures are unaudited and presented in US dollars.",
                    72.0,
                    590.0,
                    330.0,
                    11.0,
                ),
            ],
        };
        let mut out = Vec::new();
        detect_page_tables(&g, &page, &mut out);
        assert_eq!(out.len(), 1, "expected 1 borderless table: {out:?}");
        assert_eq!((out[0].rows, out[0].cols), (4, 4));
        assert_eq!(out[0].cells[0], vec!["Region", "Q1", "Q2", "YoY"]);
        assert_eq!(
            out[0].cells[1],
            vec!["North America", "$4.2M", "$4.8M", "+14%"]
        );
        assert_eq!(out[0].cells[3], vec!["APAC", "$1.8M", "$2.2M", "+22%"]);
    }

    #[test]
    fn single_rule_header_underline_and_shaded_header_recover_body() {
        // Single header underline with only 2 rows (anchored -> min_rows = 2).
        let g_single = PageGraphics {
            page_number: 1,
            width: 612.0,
            height: 792.0,
            h_lines: vec![Seg {
                x0: 72.0,
                y0: 676.0,
                x1: 320.0,
                y1: 676.0,
            }],
            v_lines: vec![],
        };
        let page_single = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![
                mk_sized("Metric", 72.0, 682.0, 35.0, 10.0),
                mk_sized("Baseline", 180.0, 682.0, 44.0, 10.0),
                mk_sized("New", 270.0, 682.0, 24.0, 10.0),
                mk_sized("Latency", 72.0, 660.0, 40.0, 10.0),
                mk_sized("42ms", 180.0, 660.0, 28.0, 10.0),
                mk_sized("18ms", 270.0, 660.0, 28.0, 10.0),
            ],
        };
        let mut out = Vec::new();
        detect_page_tables(&g_single, &page_single, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].rows, out[0].cols), (2, 3));
        assert_eq!(out[0].cells[1], vec!["Latency", "42ms", "18ms"]);

        // Shaded header bar only (2 h-lines enclosing header row, body unruled below).
        let g_shaded = PageGraphics {
            page_number: 1,
            width: 612.0,
            height: 792.0,
            h_lines: vec![
                Seg {
                    x0: 72.0,
                    y0: 696.0,
                    x1: 320.0,
                    y1: 696.0,
                },
                Seg {
                    x0: 72.0,
                    y0: 676.0,
                    x1: 320.0,
                    y1: 676.0,
                },
            ],
            v_lines: vec![
                Seg {
                    x0: 72.0,
                    y0: 676.0,
                    x1: 72.0,
                    y1: 696.0,
                },
                Seg {
                    x0: 320.0,
                    y0: 676.0,
                    x1: 320.0,
                    y1: 696.0,
                },
            ],
        };
        let mut page_shaded = page_single;
        page_shaded.text_content.extend([
            mk_sized("Memory", 72.0, 644.0, 40.0, 10.0),
            mk_sized("128MB", 180.0, 644.0, 34.0, 10.0),
            mk_sized("64MB", 270.0, 644.0, 28.0, 10.0),
        ]);
        let mut out_shaded = Vec::new();
        detect_page_tables(&g_shaded, &page_shaded, &mut out_shaded);
        assert_eq!(out_shaded.len(), 1);
        assert_eq!((out_shaded[0].rows, out_shaded[0].cols), (3, 3));
        assert_eq!(out_shaded[0].cells[0], vec!["Metric", "Baseline", "New"]);
        assert_eq!(out_shaded[0].cells[2], vec!["Memory", "128MB", "64MB"]);
    }

    #[test]
    fn short_cell_highlight_vlines_do_not_corrupt_booktabs_columns() {
        // 3-column booktabs table with a 1-row cell highlight rectangle around col 2.
        let g = PageGraphics {
            page_number: 1,
            width: 400.0,
            height: 200.0,
            h_lines: vec![
                Seg {
                    x0: 20.0,
                    y0: 120.0,
                    x1: 300.0,
                    y1: 120.0,
                },
                Seg {
                    x0: 20.0,
                    y0: 96.0,
                    x1: 300.0,
                    y1: 96.0,
                },
                Seg {
                    x0: 20.0,
                    y0: 40.0,
                    x1: 300.0,
                    y1: 40.0,
                },
            ],
            v_lines: vec![
                // Single-row cell highlight edges (only 14pt tall out of 80pt table).
                Seg {
                    x0: 20.0,
                    y0: 60.0,
                    x1: 20.0,
                    y1: 74.0,
                },
                Seg {
                    x0: 210.0,
                    y0: 60.0,
                    x1: 210.0,
                    y1: 74.0,
                },
                Seg {
                    x0: 300.0,
                    y0: 60.0,
                    x1: 300.0,
                    y1: 74.0,
                },
            ],
        };
        let page = PdfPage {
            index: 0,
            width: 400.0,
            height: 200.0,
            text_content: vec![
                mk_sized("Threshold", 25.0, 104.0, 48.0, 10.0),
                mk_sized("Positive", 120.0, 104.0, 42.0, 10.0),
                mk_sized("Negative", 220.0, 104.0, 46.0, 10.0),
                mk_sized("0.85", 25.0, 80.0, 22.0, 10.0),
                mk_sized("1789", 120.0, 80.0, 24.0, 10.0),
                mk_sized("727", 220.0, 80.0, 18.0, 10.0),
                mk_sized("0.80", 25.0, 62.0, 22.0, 10.0),
                mk_sized("3088", 120.0, 62.0, 24.0, 10.0),
                mk_sized("1083", 220.0, 62.0, 24.0, 10.0),
                mk_sized("0.75", 25.0, 46.0, 22.0, 10.0),
                mk_sized("4688", 120.0, 46.0, 24.0, 10.0),
                mk_sized("1547", 220.0, 46.0, 24.0, 10.0),
            ],
        };
        let mut out = Vec::new();
        detect_page_tables(&g, &page, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].rows, out[0].cols), (4, 3));
        assert_eq!(out[0].cells[0], vec!["Threshold", "Positive", "Negative"]);
    }

    #[test]
    fn rejects_two_column_prose_lists_tocs_affiliations_and_equations() {
        let empty_g = PageGraphics {
            page_number: 1,
            width: 612.0,
            height: 792.0,
            h_lines: vec![],
            v_lines: vec![],
        };

        // 1. Two-column academic prose.
        let two_col = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![
                mk_sized(
                    "In this paper we study deterministic document",
                    54.0,
                    700.0,
                    230.0,
                    10.0,
                ),
                mk_sized(
                    "however, prior approaches relied on brittle",
                    320.0,
                    700.0,
                    230.0,
                    10.0,
                ),
                mk_sized(
                    "parsing pipelines that operate across several",
                    54.0,
                    686.0,
                    230.0,
                    10.0,
                ),
                mk_sized(
                    "heuristics and failed whenever horizontal",
                    320.0,
                    686.0,
                    230.0,
                    10.0,
                ),
                mk_sized(
                    "office and archival formats without external",
                    54.0,
                    672.0,
                    230.0,
                    10.0,
                ),
                mk_sized(
                    "ruling lines were omitted by the author",
                    320.0,
                    672.0,
                    230.0,
                    10.0,
                ),
                mk_sized(
                    "dependencies or heavy machine learning models.",
                    54.0,
                    658.0,
                    230.0,
                    10.0,
                ),
                mk_sized(
                    "during publication in modern PDF toolchains.",
                    320.0,
                    658.0,
                    230.0,
                    10.0,
                ),
            ],
        };
        let mut out = Vec::new();
        detect_page_tables(&empty_g, &two_col, &mut out);
        assert!(
            out.is_empty(),
            "2-column prose misdetected as table: {out:?}"
        );

        // 2. Bulleted list, numbered list, and pseudocode line numbers.
        for markers in [
            ["•", "•", "•", "•"],
            ["1.", "2.", "3.", "4."],
            ["[1]", "[2]", "[3]", "[4]"],
            ["1:", "2:", "3:", "4:"],
        ] {
            let list_page = PdfPage {
                index: 0,
                width: 612.0,
                height: 792.0,
                text_content: markers
                    .iter()
                    .enumerate()
                    .flat_map(|(i, m)| {
                        let y = 700.0 - i as f64 * 16.0;
                        [
                            mk_sized(m, 72.0, y, 12.0, 10.0),
                            mk_sized(
                                &format!("Item description number {}", i + 1),
                                98.0,
                                y,
                                160.0,
                                10.0,
                            ),
                        ]
                    })
                    .collect(),
            };
            let mut list_out = Vec::new();
            detect_page_tables(&empty_g, &list_page, &mut list_out);
            assert!(
                list_out.is_empty(),
                "list markers {markers:?} misdetected as table: {list_out:?}"
            );
        }

        // 3. Dot-leader TOC.
        let toc_page = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![
                mk_sized(
                    "1 Introduction .......................",
                    72.0,
                    700.0,
                    300.0,
                    10.0,
                ),
                mk_sized("3", 480.0, 700.0, 8.0, 10.0),
                mk_sized(
                    "2 Methodology ........................",
                    72.0,
                    684.0,
                    300.0,
                    10.0,
                ),
                mk_sized("9", 480.0, 684.0, 8.0, 10.0),
                mk_sized(
                    "3 Evaluation .........................",
                    72.0,
                    668.0,
                    300.0,
                    10.0,
                ),
                mk_sized("18", 476.0, 668.0, 14.0, 10.0),
            ],
        };
        let mut toc_out = Vec::new();
        detect_page_tables(&empty_g, &toc_page, &mut toc_out);
        assert!(toc_out.is_empty(), "TOC misdetected as table: {toc_out:?}");

        // 4. Numbered equations.
        let eq_page = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![
                mk_sized("H(X) = - sum p(x) log p(x)", 160.0, 700.0, 180.0, 10.0),
                mk_sized("(1)", 500.0, 700.0, 16.0, 10.0),
                mk_sized("I(X;Y) = H(X) - H(X|Y)", 160.0, 678.0, 160.0, 10.0),
                mk_sized("(2)", 500.0, 678.0, 16.0, 10.0),
                mk_sized("C = max I(X;Y)", 160.0, 656.0, 120.0, 10.0),
                mk_sized("(3)", 500.0, 656.0, 16.0, 10.0),
            ],
        };
        let mut eq_out = Vec::new();
        detect_page_tables(&empty_g, &eq_page, &mut eq_out);
        assert!(
            eq_out.is_empty(),
            "equations misdetected as table: {eq_out:?}"
        );

        // 5. Two-column author/affiliation block with emails.
        let affil_page = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: vec![
                mk_sized("1 School of EECS, Penn State", 100.0, 700.0, 160.0, 10.0),
                mk_sized("2 Anomalee Inc.", 350.0, 700.0, 90.0, 10.0),
                mk_sized("University Park, PA, USA", 110.0, 686.0, 140.0, 10.0),
                mk_sized("State College, PA, USA", 340.0, 686.0, 120.0, 10.0),
                mk_sized("author1@psu.edu", 120.0, 672.0, 110.0, 10.0),
                mk_sized("author.110@gmail.com", 340.0, 672.0, 115.0, 10.0),
            ],
        };
        let mut affil_out = Vec::new();
        detect_page_tables(&empty_g, &affil_page, &mut affil_out);
        assert!(
            affil_out.is_empty(),
            "affiliation block misdetected as table: {affil_out:?}"
        );
    }

    #[test]
    fn recovers_borderless_table_inside_one_column_of_two_column_page() {
        let g = PageGraphics {
            page_number: 1,
            width: 612.0,
            height: 792.0,
            h_lines: vec![],
            v_lines: vec![],
        };
        // Left column (x 54..284): 3-col borderless table below prose.
        // Right column (x 320..550): wrapped prose throughout.
        let mut frags = vec![
            mk_sized(
                "We evaluate three models on SST-2.",
                54.0,
                720.0,
                220.0,
                10.0,
            ),
            mk_sized(
                "Prior work focused mainly on vision",
                320.0,
                720.0,
                225.0,
                10.0,
            ),
            mk_sized("Model", 54.0, 680.0, 34.0, 9.5),
            mk_sized("Acc", 150.0, 680.0, 22.0, 9.5),
            mk_sized("F1", 220.0, 680.0, 16.0, 9.5),
            mk_sized(
                "benchmarks with ruled grid borders",
                320.0,
                706.0,
                225.0,
                10.0,
            ),
            mk_sized("Small", 54.0, 664.0, 32.0, 9.5),
            mk_sized("91.2", 150.0, 664.0, 22.0, 9.5),
            mk_sized("90.8", 220.0, 664.0, 22.0, 9.5),
            mk_sized(
                "while modern scientific publications",
                320.0,
                692.0,
                225.0,
                10.0,
            ),
            mk_sized("Base", 54.0, 648.0, 28.0, 9.5),
            mk_sized("94.1", 150.0, 648.0, 22.0, 9.5),
            mk_sized("93.9", 220.0, 648.0, 22.0, 9.5),
            mk_sized(
                "increasingly prefer clean borderless",
                320.0,
                678.0,
                225.0,
                10.0,
            ),
            mk_sized("Large", 54.0, 632.0, 32.0, 9.5),
            mk_sized("95.6", 150.0, 632.0, 22.0, 9.5),
            mk_sized("95.5", 220.0, 632.0, 22.0, 9.5),
            mk_sized(
                "layouts aligned strictly by whitespace",
                320.0,
                664.0,
                225.0,
                10.0,
            ),
            mk_sized(
                "across columns without vertical rules.",
                320.0,
                650.0,
                225.0,
                10.0,
            ),
            mk_sized(
                "Additional prose follows the results.",
                320.0,
                636.0,
                225.0,
                10.0,
            ),
        ];
        // Add a few more right-column lines so the 2-column page layout is unmistakable.
        frags.push(mk_sized(
            "These findings generalize to longer texts.",
            320.0,
            622.0,
            225.0,
            10.0,
        ));
        let page = PdfPage {
            index: 0,
            width: 612.0,
            height: 792.0,
            text_content: frags,
        };
        let mut out = Vec::new();
        detect_page_tables(&g, &page, &mut out);
        assert_eq!(out.len(), 1, "expected embedded table only: {out:?}");
        assert_eq!((out[0].rows, out[0].cols), (4, 3));
        assert_eq!(out[0].cells[0], vec!["Model", "Acc", "F1"]);
        assert_eq!(out[0].cells[3], vec!["Large", "95.6", "95.5"]);
    }
}
