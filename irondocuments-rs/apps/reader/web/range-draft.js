// SPDX-License-Identifier: AGPL-3.0-or-later
// Pure parsing: pasted formulas are evaluated only under an explicit formula mode.
export function parseAddress(text) {
  const match = /^([A-Z]{1,3})([1-9][0-9]*)$/.exec(text.trim().toUpperCase());
  if (!match) throw new Error("Enter an A1 address without sheet prefixes.");
  const column = [...match[1]].reduce((n, c) => n * 26 + c.charCodeAt(0) - 64, 0) - 1;
  const row = Number(match[2]) - 1;
  if (column >= 16384 || row >= 1048576) throw new Error("Range exceeds worksheet bounds.");
  return {row, column};
}
function bounded(region) {
  if (region.rows < 1 || region.columns < 1 || region.rows > 50 || region.columns > 25 || region.rows * region.columns > 500) throw new Error("Ranges allow at most 50 rows, 25 columns and 500 cells.");
  if (region.row + region.rows > 1048576 || region.column + region.columns > 16384) throw new Error("Range exceeds worksheet bounds.");
  return region;
}
export function clearRegion(text) {
  const parts = text.split(":");
  if (parts.length > 2) throw new Error("Enter a single rectangular A1 range.");
  const start = parseAddress(parts[0]), end = parseAddress(parts[1] ?? parts[0]);
  return bounded({...start, rows: end.row - start.row + 1, columns: end.column - start.column + 1});
}
export function pasteRegion(start, text, mode) {
  if (!['text', 'typed', 'formulas'].includes(mode)) throw new Error("Choose a paste interpretation.");
  if (text === "") throw new Error("Enter tab-separated values, or use explicit clear range.");
  if (new TextEncoder().encode(text).length > 1048576) throw new Error("Paste is limited to 1 MiB.");
  const normalized = text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
  // A single terminal newline from a spreadsheet clipboard is a record terminator.
  const lines = (normalized.endsWith("\n") ? normalized.slice(0, -1) : normalized).split("\n");
  if (lines.length > 50) throw new Error("Paste is limited to 50 rows.");
  const values = lines.map(line => line.split("\t"));
  const columns = values[0].length;
  if (values.some(row => row.length !== columns)) throw new Error("Paste must be rectangular tab-separated text; quoted multiline fields are unsupported.");
  const region = bounded({...parseAddress(start), rows: values.length, columns});
  return {...region, values: values.map(row => row.map(text => {
    if (mode === 'text') return {value:{type:'text',value:text}, formula:null};
    if (mode === 'formulas' && text.startsWith('=')) {
      if (!text.slice(1).trim()) throw new Error("A pasted formula cannot be empty.");
      return {value:{type:'empty'},formula:text.slice(1)};
    }
    if (text === '') return {value:{type:'empty'},formula:null};
    if (/^(true|false)$/i.test(text)) return {value:{type:'bool',value:text.toLowerCase()==='true'},formula:null};
    if (/^[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?$/.test(text) && Number.isFinite(Number(text))) return {value:{type:'number',value:Number(text)},formula:null};
    return {value:{type:'text',value:text},formula:null};
  }))};
}
export function rangeCommands(region, view, sheet, inspection, clear = false) {
  if (view.sheet !== sheet || view.row !== region.row || view.column !== region.column || view.rows !== region.rows || view.columns !== region.columns) throw new Error("Incomplete range inspection; no changes proposed.");
  if (view.merges_truncated || view.merges.length) throw new Error("Ranges intersecting merged cells are read-only in this editor.");
  if (!inspection && (view.hidden || view.row_indices.length !== region.rows || view.column_indices.length !== region.columns)) throw new Error("Range contains hidden content. Enable explicit inspection before drafting.");
  const original = new Map(view.cells.map(cell => [`${cell.row}:${cell.column}`, cell]));
  const commands = [];
  for (let r = 0; r < region.rows; r++) for (let c = 0; c < region.columns; c++) {
    const row = region.row + r, column = region.column + c;
    commands.push(clear ? {command:'clear_cell',sheet,row,column} : {command:'set_cell',sheet,cell:{...original.get(`${row}:${column}`),row,column,...region.values[r][c]}});
  }
  return commands;
}
