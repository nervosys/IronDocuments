// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::{PdfError, sheet::Sheet};
use std::collections::HashMap;
/// Whether a cell holds anything a merge would hide: a value, a formula or a link.
/// A covered cell with only a style is written as a covered cell, which carries
/// no style, so it is not data.
fn holds_content(cell: &crate::sheet::Cell) -> bool {
    !cell.value.is_empty() || cell.formula.is_some() || cell.href.is_some()
}

pub fn positions(sheet: &Sheet) -> Result<HashMap<(u32, u32), usize>, PdfError> {
    let fail = |why: &str| PdfError::Unsupported(format!("ODS merges: {why}"));
    let mut result = HashMap::new();
    if sheet.merges.len() > 4096 {
        return Err(fail("more than 4096 ranges"));
    }
    for (index, m) in sheet.merges.iter().enumerate() {
        if m.first_row > m.last_row
            || m.first_column > m.last_column
            || m.last_row >= 1048576
            || m.last_column >= 16384
        {
            return Err(fail("invalid range bounds"));
        }
        // The top-left cell may hold nothing: a structural edit can move a merge's
        // corner onto an empty cell. It is written as an empty spanning cell.
        let area =
            u64::from(m.last_row - m.first_row + 1) * u64::from(m.last_column - m.first_column + 1);
        if area < 2 {
            return Err(fail("single-cell ranges are not merges"));
        }
        if result.len() as u64 + area > crate::sheet_edit::MERGE_AREA_LIMIT {
            return Err(fail("covered area exceeds the merge limit"));
        }
        for row in m.first_row..=m.last_row {
            for col in m.first_column..=m.last_column {
                if result.insert((row, col), index).is_some() {
                    return Err(fail("overlapping ranges"));
                }
                let anchor = (row, col) == (m.first_row, m.first_column);
                if !anchor && sheet.cell(row, col).is_some_and(holds_content) {
                    return Err(fail("covered cells contain modeled data"));
                }
            }
        }
    }
    Ok(result)
}
