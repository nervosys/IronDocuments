// SPDX-License-Identifier: AGPL-3.0-or-later
//! Bounded sparse cell windows with explicit hidden-content inspection.
use crate::session::Session;
use serde_json::{Value, json};

fn integer(params: &Value, name: &str, default: u32) -> Result<u32, String> {
    match params.get(name) {
        None => Ok(default),
        Some(value) => value
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| format!("{name} must be a nonnegative integer")),
    }
}

pub fn query(session: &Session, params: &Value) -> Result<Value, String> {
    let book = session
        .workbook()
        .ok_or("this document has no typed workbook")?;
    let include_hidden = match params.get("include_hidden") {
        None => false,
        Some(value) => value.as_bool().ok_or("include_hidden must be a boolean")?,
    };
    let default =
        book.sheets
            .iter()
            .position(|sheet| include_hidden || !sheet.hidden)
            .ok_or("no visible worksheets; enable hidden inspection explicitly")? as u32;
    let index = integer(params, "sheet", default)?;
    let sheet = book
        .sheets
        .get(index as usize)
        .ok_or("the worksheet does not exist")?;
    if sheet.hidden && !include_hidden {
        return Err("hidden worksheet requires explicit inspection".into());
    }
    let row = integer(params, "row", 0)?;
    let column = integer(params, "column", 0)?;
    let rows = integer(params, "rows", 20)?;
    let columns = integer(params, "columns", 8)?;
    if rows == 0 || rows > 50 || columns == 0 || columns > 25 || rows * columns > 500 {
        return Err(
            "cell windows require 1–50 rows, 1–25 columns and at most 500 positions".into(),
        );
    }
    if row >= 1_048_576 || column >= 16_384 {
        return Err("cell window starts outside worksheet bounds".into());
    }
    let end_row = row.saturating_add(rows).min(1_048_576);
    let end_column = column.saturating_add(columns).min(16_384);
    let row_indices: Vec<_> = (row..end_row)
        .filter(|r| include_hidden || !sheet.hidden_rows.contains(r))
        .collect();
    let column_indices: Vec<_> = (column..end_column)
        .filter(|c| include_hidden || !sheet.hidden_columns.contains(c))
        .collect();
    let mut cells = Vec::new();
    for &wanted_row in &row_indices {
        let start = sheet
            .cells
            .partition_point(|cell| (cell.row, cell.column) < (wanted_row, column));
        for cell in sheet.cells[start..]
            .iter()
            .take_while(|cell| cell.row == wanted_row && cell.column < end_column)
        {
            if column_indices.contains(&cell.column) {
                cells.push(cell);
            }
        }
    }
    let all_sheets: Vec<_> = book
        .sheets
        .iter()
        .enumerate()
        .filter(|(_, s)| include_hidden || !s.hidden)
        .take(129)
        .map(|(index, s)| json!({"index":index,"name":s.name,"hidden":s.hidden}))
        .collect();
    let all_merges: Vec<_> = sheet
        .merges
        .iter()
        .filter(|range| {
            range.last_row >= row
                && range.first_row < end_row
                && range.last_column >= column
                && range.first_column < end_column
        })
        .take(257)
        .collect();
    // A styled cell carries its look; a window cell that is not listed takes
    // the run covering it. The runs that reach the window are sent with it.
    let styles = &book.styles;
    let cells: Vec<Value> = cells
        .iter()
        .map(|cell| irondocuments::cell_style::cell_json(styles, cell))
        .collect();
    let mut region = json!({
        "revision":irondocuments::command::revision(session.log()),
        "sheet":index,"name":sheet.name,"hidden":sheet.hidden,"row":row,"column":column,
        "rows":end_row-row,"columns":end_column-column,"row_indices":row_indices,"column_indices":column_indices,
        "cells":cells,"sheets":all_sheets.iter().take(128).collect::<Vec<_>>(),"sheets_truncated":all_sheets.len()>128,
        "merges":all_merges.iter().take(256).collect::<Vec<_>>(),"merges_truncated":all_merges.len()>256,
        "hidden_rows":(row..end_row).filter(|r| sheet.hidden_rows.contains(r)).collect::<Vec<_>>(),
        "hidden_columns":(column..end_column).filter(|c| sheet.hidden_columns.contains(c)).collect::<Vec<_>>()
    });
    let row_runs = irondocuments::cell_style::runs_json(&sheet.row_styles, styles, row..end_row);
    if !row_runs.is_empty() {
        region["row_styles"] = Value::Array(row_runs);
    }
    let column_runs =
        irondocuments::cell_style::runs_json(&sheet.column_styles, styles, column..end_column);
    if !column_runs.is_empty() {
        region["column_styles"] = Value::Array(column_runs);
    }
    Ok(region)
}

#[cfg(test)]
mod tests {
    use super::*;
    use irondocuments::{
        adf::write::AdfWriter,
        doc::SemanticDoc,
        sheet::{Cell, Sheet, Value as CellValue, Workbook},
    };

    #[test]
    fn sparse_regions_exclude_hidden_content_until_explicit_inspection() {
        let mut visible = Sheet::new("Visible");
        visible.hidden_rows = vec![1];
        visible.hidden_columns = vec![1];
        visible.set(Cell::new(0, 0, CellValue::Number(42.0)));
        visible.set(Cell::new(1, 0, CellValue::Text("Hidden row".into())));
        visible.set(Cell::new(0, 1, CellValue::Text("Hidden column".into())));
        visible.set(Cell::new(
            999_999,
            16_000,
            CellValue::Text("Far sparse value".into()),
        ));
        let mut hidden = Sheet::new("Hidden sheet");
        hidden.hidden = true;
        hidden.set(Cell::new(
            0,
            0,
            CellValue::Text("Hidden sheet evidence".into()),
        ));
        let bytes = AdfWriter::new().write_workbook(
            &Workbook {
                sheets: vec![visible, hidden],
                ..Default::default()
            },
            &SemanticDoc::default(),
            "adf",
        );
        let session = Session::open(bytes).unwrap();
        let before = session.log().encode();
        let normal = query(&session, &json!({"rows":3,"columns":3})).unwrap();
        assert_eq!(normal["cells"].as_array().unwrap().len(), 1);
        assert_eq!(normal["row_indices"], json!([0, 2]));
        assert_eq!(normal["column_indices"], json!([0, 2]));
        assert_eq!(normal["sheets"].as_array().unwrap().len(), 1);
        let forensic = query(
            &session,
            &json!({"include_hidden":true,"rows":3,"columns":3}),
        )
        .unwrap();
        assert_eq!(forensic["cells"].as_array().unwrap().len(), 3);
        assert!(query(&session, &json!({"sheet":1})).is_err());
        assert!(
            query(&session, &json!({"sheet":1,"include_hidden":true})).unwrap()["hidden"]
                .as_bool()
                .unwrap()
        );
        let sparse = query(
            &session,
            &json!({"row":999_999,"column":16_000,"rows":1,"columns":1}),
        )
        .unwrap();
        assert_eq!(sparse["cells"][0]["value"]["value"], "Far sparse value");
        for invalid in [
            json!({"rows":50,"columns":25}),
            json!({"row":1_048_576}),
            json!({"columns":0}),
            json!({"include_hidden":"true"}),
        ] {
            assert!(query(&session, &invalid).is_err());
        }
        assert_eq!(session.log().encode(), before);
        assert!(!session.is_dirty());
    }
}
