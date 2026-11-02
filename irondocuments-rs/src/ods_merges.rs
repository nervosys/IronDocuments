// SPDX-License-Identifier: AGPL-3.0-or-later
use crate::{PdfError, sheet::Sheet};
use std::collections::HashMap;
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
        if sheet.cell(m.first_row, m.first_column).is_none() {
            return Err(fail("merge anchor must have a modeled cell"));
        }
        let area =
            u64::from(m.last_row - m.first_row + 1) * u64::from(m.last_column - m.first_column + 1);
        if area < 2 {
            return Err(fail("single-cell ranges are not merges"));
        }
        if result.len() as u64 + area > 250000 {
            return Err(fail("covered area exceeds 250000 positions"));
        }
        for row in m.first_row..=m.last_row {
            for col in m.first_column..=m.last_column {
                if result.insert((row, col), index).is_some() {
                    return Err(fail("overlapping ranges"));
                }
                if (row, col) != (m.first_row, m.first_column) && sheet.cell(row, col).is_some() {
                    return Err(fail("covered cells contain modeled data"));
                }
            }
        }
    }
    Ok(result)
}
