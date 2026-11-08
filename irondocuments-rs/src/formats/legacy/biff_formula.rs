// SPDX-License-Identifier: AGPL-3.0-or-later
//! BIFF8 formula token streams, decoded into Excel formula text.
//!
//! A formula in an `.xls` file is not text. It is a postfix program of tokens
//! (`PtgRef`, `PtgInt`, `PtgAdd`, `PtgFuncVar`, ...) that a reader replays on a
//! stack to rebuild the expression. This module does that replay and writes the
//! expression back as the text the rest of the crate reads, so an `.xls` formula
//! and an `.xlsx` formula of the same workbook meet the same evaluator.
//!
//! Two rules govern it:
//!
//! - **Anything it cannot decode is refused for that formula, not guessed.** An
//!   unknown token, an external workbook, a function id outside [`FUNCTIONS`]
//!   or a defined name it did not read returns an `Err` with the reason. The
//!   caller keeps the cell's cached value and records the reason; it never
//!   writes a formula whose meaning it did not establish.
//! - **Text is rebuilt with the least parentheses that keep the meaning.** Each
//!   operand carries the precedence of the operator that produced it, and a
//!   child is bracketed only when its precedence would otherwise change the
//!   parse. The explicit `PtgParen` token is kept as the parentheses it stands
//!   for.
//!
//! The token layouts were checked against Excel 97-2003 and LibreOffice 26.8
//! output (`tests/xls_import.rs`), not copied from another reader.

use crate::formats::format_number_exact;
use crate::sheet::{CellError, column_name};

/// What the rest of the workbook says about the names a formula can use.
pub struct Context<'a> {
    /// Every sheet in `BOUNDSHEET` order, chart sheets included, since `ixti`
    /// and `PtgName` scope count them.
    pub sheets: &'a [String],
    /// The `EXTERNSHEET` table: which book and sheet range each `ixti` names.
    pub externs: &'a [ExternSheet],
    /// For each `SUPBOOK`, whether it is this workbook (`true`) or another one.
    pub supbook_internal: &'a [bool],
    /// For each `SUPBOOK`, the file name of the other workbook it names, or
    /// empty when it names none. Parallel to `supbook_internal`.
    pub supbook_names: &'a [String],
    /// Defined names by their one-based index, as `PtgName` refers to them.
    /// `None` for a name this reader did not import.
    pub names: &'a [Option<String>],
}

/// One `EXTERNSHEET` entry: a `SUPBOOK` index and a range of sheet indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternSheet {
    pub book: u16,
    pub first: u16,
    pub last: u16,
}

/// The largest text a single formula may produce. A formula Excel accepts is
/// far shorter; this bounds what a hostile stream can make the reader build.
const MAX_TEXT: usize = 8_192;
/// The deepest stack a formula may build.
const MAX_STACK: usize = 1_024;

/// Precedence, as the parser of the rest of the crate reads it. Higher binds
/// tighter. Comparison is loosest; the reference operators bind tightest.
const P_COMPARE: u8 = 1;
const P_CONCAT: u8 = 2;
const P_ADD: u8 = 3;
const P_MUL: u8 = 4;
const P_POWER: u8 = 5;
const P_PERCENT: u8 = 6;
const P_NEGATE: u8 = 7;
const P_UNION: u8 = 8;
const P_INTERSECT: u8 = 9;
const P_RANGE: u8 = 10;
const P_ATOM: u8 = 11;

/// One operand on the stack: its text and the precedence it binds at.
#[derive(Debug, Clone)]
struct Item {
    text: String,
    prec: u8,
}

impl Item {
    fn atom(text: impl Into<String>) -> Item {
        Item {
            text: text.into(),
            prec: P_ATOM,
        }
    }

    /// The text, bracketed when the operator above it binds tighter.
    fn under(&self, prec: u8) -> String {
        if self.prec < prec {
            format!("({})", self.text)
        } else {
            self.text.clone()
        }
    }
}

/// Decode a formula's tokens into Excel text.
///
/// `at` is the cell the formula sits in. It is needed only for the relative
/// forms (`PtgRefN`, `PtgAreaN`), which a shared formula uses; a defined name
/// has no cell, so it passes `None` and such a token there is refused.
pub fn decode(tokens: &[u8], at: Option<(u32, u32)>, ctx: &Context) -> Result<String, String> {
    let mut stack: Vec<Item> = Vec::new();
    let mut pos = 0usize;

    while pos < tokens.len() {
        let ptg = tokens[pos];
        pos += 1;
        // Each token comes in three classes -- reference, value and array --
        // that differ only in the top two bits. The class does not change the
        // text, so the class bits are folded away here.
        let kind = if ptg >= 0x20 { (ptg & 0x1F) | 0x20 } else { ptg };

        match kind {
            // PtgExp names a shared formula elsewhere; a cell resolves it before
            // decoding. Met inside an expression it has no meaning.
            0x01 => return Err("a shared formula token inside an expression".into()),
            0x02 => return Err("a data table (PtgTbl)".into()),

            0x03..=0x11 => {
                let right = pop(&mut stack)?;
                let left = pop(&mut stack)?;
                let (symbol, prec) = binary_operator(kind);
                let text = format!(
                    "{}{}{}",
                    left.under(prec),
                    symbol,
                    // The right operand is bracketed at equal precedence too:
                    // every operator here is left-associative.
                    if right.prec <= prec {
                        format!("({})", right.text)
                    } else {
                        right.text.clone()
                    }
                );
                stack.push(Item { text, prec });
            }

            // Unary plus, unary minus and percent.
            0x12 => {
                let operand = pop(&mut stack)?;
                stack.push(Item {
                    text: format!("+{}", operand.under(P_NEGATE)),
                    prec: P_NEGATE,
                });
            }
            0x13 => {
                let operand = pop(&mut stack)?;
                stack.push(Item {
                    text: format!("-{}", operand.under(P_NEGATE)),
                    prec: P_NEGATE,
                });
            }
            0x14 => {
                let operand = pop(&mut stack)?;
                stack.push(Item {
                    text: format!("{}%", operand.under(P_PERCENT)),
                    prec: P_PERCENT,
                });
            }
            0x15 => {
                let operand = pop(&mut stack)?;
                stack.push(Item::atom(format!("({})", operand.text)));
            }
            // A missing argument, as in `IF(A1,,2)`: an empty operand.
            0x16 => stack.push(Item::atom("")),

            // PtgStr: a character count, a width flag and the characters.
            0x17 => {
                let count = *byte(tokens, pos)? as usize;
                let flags = *byte(tokens, pos + 1)?;
                let (text, used) = super::xls::read_string_body(
                    tokens.get(pos + 2..).ok_or("a truncated string token")?,
                    count,
                    flags,
                )
                .ok_or("a truncated string token")?;
                pos += 2 + used;
                stack.push(Item::atom(format!("\"{}\"", text.replace('"', "\"\""))));
            }

            // PtgAttr: control flow and optimiser hints. Only `tAttrSum` changes
            // the expression: it is the `SUM` of one operand, written without a
            // function token.
            0x19 => {
                let flags = *byte(tokens, pos)?;
                let value = u16_le(tokens, pos + 1)? as usize;
                match flags {
                    // tAttrSum
                    0x10 => {
                        let operand = pop(&mut stack)?;
                        stack.push(Item::atom(format!("SUM({})", operand.text)));
                        pos += 3;
                    }
                    // tAttrChoose: a jump table of cOffset + 1 entries.
                    0x04 => {
                        let entries = value + 1;
                        pos += 3 + 2 * entries;
                    }
                    // tAttrSemi, tAttrIf, tAttrGoto, tAttrBaxcel, tAttrSpace:
                    // none of them alters the value.
                    0x01 | 0x02 | 0x08 | 0x20 | 0x40 => pos += 3,
                    other => return Err(format!("an attribute token of kind 0x{other:02X}")),
                }
            }

            // Literal values.
            0x1C => {
                let code = *byte(tokens, pos)?;
                let error = error_from_biff(code)
                    .ok_or_else(|| format!("an error literal 0x{code:02X}"))?;
                stack.push(Item::atom(error.code()));
                pos += 1;
            }
            0x1D => {
                let value = *byte(tokens, pos)?;
                stack.push(Item::atom(if value != 0 { "TRUE" } else { "FALSE" }));
                pos += 1;
            }
            0x1E => {
                let value = u16_le(tokens, pos)?;
                stack.push(Item::atom(value.to_string()));
                pos += 2;
            }
            0x1F => {
                let value = f64_le(tokens, pos)?;
                if !value.is_finite() {
                    return Err("a non-finite number constant".into());
                }
                let text = format_number_exact(value);
                stack.push(Item {
                    prec: if value < 0.0 { P_NEGATE } else { P_ATOM },
                    text,
                });
                pos += 8;
            }

            // Functions. PtgFunc has a fixed argument count known from the
            // table; PtgFuncVar says how many it has.
            0x21 => {
                let id = u16_le(tokens, pos)? & 0x7FFF;
                let (name, arity) = function(id)?;
                if arity == VARIADIC {
                    return Err(format!("{name} written with a fixed argument count"));
                }
                let args = take_args(&mut stack, arity as usize)?;
                stack.push(Item::atom(format!("{name}({args})")));
                pos += 2;
            }
            0x22 => {
                let count = *byte(tokens, pos)? as usize;
                let id = u16_le(tokens, pos + 1)? & 0x7FFF;
                if id == 0x00FF {
                    // A function added after Excel 97 is named by a placeholder
                    // defined name, `_xlfn.NAME`, that is the first operand.
                    let mut items = take_items(&mut stack, count)?;
                    let first = items
                        .first()
                        .map(|item| item.text.clone())
                        .unwrap_or_default();
                    let name = first
                        .strip_prefix(FUTURE_PREFIX)
                        .filter(|name| is_function_name(name))
                        .ok_or("a user-defined function")?
                        .to_string();
                    let args = join_args(items.split_off(1));
                    stack.push(Item::atom(format!("{name}({args})")));
                } else {
                    let (name, _) = function(id)?;
                    let args = take_args(&mut stack, count)?;
                    stack.push(Item::atom(format!("{name}({args})")));
                }
                pos += 3;
            }

            // PtgName: an index into the defined names, one-based.
            0x23 => {
                let index = u16_le(tokens, pos)? as usize;
                let name = index
                    .checked_sub(1)
                    .and_then(|at| ctx.names.get(at))
                    .and_then(|name| name.clone())
                    .ok_or_else(|| format!("a defined name (index {index}) that was not read"))?;
                stack.push(Item::atom(name));
                // The index is four bytes on disk; the upper two are unused.
                pos += 4;
            }

            // PtgRef, PtgRefN: one cell.
            0x24 => {
                let text = cell_text(tokens, pos, false, at)?;
                stack.push(Item::atom(text));
                pos += 4;
            }
            0x2C => {
                let text = cell_text(tokens, pos, true, at)?;
                stack.push(Item::atom(text));
                pos += 4;
            }
            // PtgArea, PtgAreaN: a rectangle.
            0x25 => {
                let text = area_text(tokens, pos, false, at)?;
                stack.push(Item {
                    text,
                    prec: P_RANGE,
                });
                pos += 8;
            }
            0x2D => {
                let text = area_text(tokens, pos, true, at)?;
                stack.push(Item {
                    text,
                    prec: P_RANGE,
                });
                pos += 8;
            }
            // PtgMemArea, PtgMemErr, PtgMemNoMem: a subexpression the file keeps
            // for its own bookkeeping. It is not an operand.
            0x26..=0x28 => pos += 6,
            0x29 => pos += 2,
            // PtgRefErr, PtgAreaErr: a reference that no longer exists.
            0x2A => {
                stack.push(Item::atom(CellError::Ref.code()));
                pos += 4;
            }
            0x2B => {
                stack.push(Item::atom(CellError::Ref.code()));
                pos += 8;
            }

            // PtgRef3d, PtgArea3d: the same, on a sheet named by `ixti`.
            0x3A => {
                let sheet = sheet_prefix(ctx, tokens, pos)?;
                let text = cell_text(tokens, pos + 2, false, at)?;
                stack.push(Item::atom(format!("{sheet}{text}")));
                pos += 6;
            }
            0x3B => {
                let sheet = sheet_prefix(ctx, tokens, pos)?;
                let text = area_text(tokens, pos + 2, false, at)?;
                stack.push(Item {
                    text: format!("{sheet}{text}"),
                    prec: P_RANGE,
                });
                pos += 10;
            }
            0x3C => {
                // A reference to a deleted sheet is refused: the sheet index it
                // would name is no longer in the file.
                let _ = sheet_prefix(ctx, tokens, pos)?;
                stack.push(Item::atom(CellError::Ref.code()));
                pos += 6;
            }
            0x3D => {
                let _ = sheet_prefix(ctx, tokens, pos)?;
                stack.push(Item::atom(CellError::Ref.code()));
                pos += 10;
            }

            other => return Err(format!("the token 0x{other:02X}")),
        }

        if stack.iter().map(|item| item.text.len()).sum::<usize>() > MAX_TEXT {
            return Err("a formula longer than the reader will build".into());
        }
        if stack.len() > MAX_STACK {
            return Err("a formula nested deeper than the reader will build".into());
        }
    }

    match stack.len() {
        1 => {
            let text = stack.pop().map(|item| item.text).unwrap_or_default();
            // A placeholder name is only a function's name; one left standing
            // alone is not a value the formula can use.
            if text.contains(FUTURE_PREFIX) {
                return Err("a function placeholder used outside a function call".into());
            }
            if text.len() > MAX_TEXT {
                return Err("a formula longer than the reader will build".into());
            }
            Ok(text)
        }
        0 => Err("an empty formula".into()),
        _ => Err("a formula that leaves more than one value".into()),
    }
}

/// The symbol and precedence of a binary token.
fn binary_operator(kind: u8) -> (&'static str, u8) {
    match kind {
        0x03 => ("+", P_ADD),
        0x04 => ("-", P_ADD),
        0x05 => ("*", P_MUL),
        0x06 => ("/", P_MUL),
        0x07 => ("^", P_POWER),
        0x08 => ("&", P_CONCAT),
        0x09 => ("<", P_COMPARE),
        0x0A => ("<=", P_COMPARE),
        0x0B => ("=", P_COMPARE),
        0x0C => (">=", P_COMPARE),
        0x0D => (">", P_COMPARE),
        0x0E => ("<>", P_COMPARE),
        0x0F => (" ", P_INTERSECT),
        0x10 => (",", P_UNION),
        _ => (":", P_RANGE),
    }
}

fn pop(stack: &mut Vec<Item>) -> Result<Item, String> {
    stack
        .pop()
        .ok_or_else(|| "a token that needs an operand the formula does not have".to_string())
}

/// Pop `count` operands, in the order they were pushed.
fn take_items(stack: &mut Vec<Item>, count: usize) -> Result<Vec<Item>, String> {
    if stack.len() < count {
        return Err("a function call with more arguments than the formula has".into());
    }
    Ok(stack.split_off(stack.len() - count))
}

/// Pop `count` operands and join them as function arguments.
fn take_args(stack: &mut Vec<Item>, count: usize) -> Result<String, String> {
    Ok(join_args(take_items(stack, count)?))
}

/// Join operands as function arguments.
fn join_args(args: Vec<Item>) -> String {
    args.iter()
        .map(|item| {
            // A union written as an argument must be bracketed, or its commas
            // would read as argument separators.
            if item.prec == P_UNION {
                format!("({})", item.text)
            } else {
                item.text.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The prefix a function added after Excel 97 carries in its placeholder name.
const FUTURE_PREFIX: &str = "_xlfn.";

/// Whether a name can be written as a function name: letters, digits, dots
/// and underscores.
fn is_function_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
}

fn byte(tokens: &[u8], at: usize) -> Result<&u8, String> {
    tokens
        .get(at)
        .ok_or_else(|| "a truncated token".to_string())
}

fn u16_le(tokens: &[u8], at: usize) -> Result<u16, String> {
    let bytes = tokens
        .get(at..at + 2)
        .ok_or_else(|| "a truncated token".to_string())?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn f64_le(tokens: &[u8], at: usize) -> Result<f64, String> {
    let bytes = tokens
        .get(at..at + 8)
        .ok_or_else(|| "a truncated token".to_string())?;
    let mut raw = [0u8; 8];
    raw.copy_from_slice(bytes);
    Ok(f64::from_le_bytes(raw))
}

/// One cell from four bytes: the row, then the column with its two flags.
///
/// BIFF8 keeps the column in the low byte and sets `fRowRel` (bit 14) and
/// `fColRel` (bit 15) above it. The absolute form is the coordinate itself. The
/// `N` form is an offset from the cell the formula sits in, which is how a
/// shared formula is stored: the row offset is signed 16-bit and the column
/// offset is a signed byte.
fn cell_text(
    tokens: &[u8],
    at: usize,
    offsets: bool,
    base: Option<(u32, u32)>,
) -> Result<String, String> {
    let row_field = u16_le(tokens, at)?;
    let col_field = u16_le(tokens, at + 2)?;
    let (row, column, rel_row, rel_col) = resolve(row_field, col_field, offsets, base)?;
    Ok(a1_text(row, column, rel_row, rel_col))
}

fn area_text(
    tokens: &[u8],
    at: usize,
    offsets: bool,
    base: Option<(u32, u32)>,
) -> Result<String, String> {
    let first_row = u16_le(tokens, at)?;
    let last_row = u16_le(tokens, at + 2)?;
    let first_col = u16_le(tokens, at + 4)?;
    let last_col = u16_le(tokens, at + 6)?;
    let (r1, c1, rr1, rc1) = resolve(first_row, first_col, offsets, base)?;
    let (r2, c2, rr2, rc2) = resolve(last_row, last_col, offsets, base)?;
    Ok(format!(
        "{}:{}",
        a1_text(r1, c1, rr1, rc1),
        a1_text(r2, c2, rr2, rc2)
    ))
}

/// Turn a stored row and column into coordinates, and report which parts are
/// relative. Refuses an offset that falls outside the sheet, and a relative
/// reference with no cell to be relative to.
fn resolve(
    row_field: u16,
    col_field: u16,
    offsets: bool,
    base: Option<(u32, u32)>,
) -> Result<(u32, u32, bool, bool), String> {
    let rel_row = col_field & 0x4000 != 0;
    let rel_col = col_field & 0x8000 != 0;
    let stored_column = (col_field & 0x00FF) as u8;

    if !offsets {
        // An absolute token carries coordinates; the flags only say whether a
        // copy would move them.
        return Ok((row_field as u32, stored_column as u32, rel_row, rel_col));
    }

    let (base_row, base_column) = base.ok_or("a relative reference outside a cell")?;
    let row = match rel_row {
        true => i64::from(base_row) + i64::from(row_field as i16),
        false => i64::from(row_field),
    };
    let column = match rel_col {
        true => i64::from(base_column) + i64::from(stored_column as i8),
        false => i64::from(stored_column),
    };
    if !(0..65_536).contains(&row) || !(0..256).contains(&column) {
        return Err("a relative reference outside the sheet".into());
    }
    Ok((row as u32, column as u32, rel_row, rel_col))
}

fn a1_text(row: u32, column: u32, rel_row: bool, rel_col: bool) -> String {
    format!(
        "{}{}{}{}",
        if rel_col { "" } else { "$" },
        column_name(column),
        if rel_row { "" } else { "$" },
        row + 1
    )
}

/// The `Sheet!` that qualifies a three-dimensional reference.
///
/// `ixti` indexes the `EXTERNSHEET` table. Only a book this file is itself are
/// read; a reference into another workbook has no value this build can know.
fn sheet_prefix(ctx: &Context, tokens: &[u8], at: usize) -> Result<String, String> {
    let ixti = u16_le(tokens, at)? as usize;
    let entry = ctx
        .externs
        .get(ixti)
        .ok_or("a sheet reference the file does not declare")?;
    let internal = ctx
        .supbook_internal
        .get(entry.book as usize)
        .copied()
        .unwrap_or(false);
    if !internal {
        let book = ctx
            .supbook_names
            .get(entry.book as usize)
            .map(String::as_str)
            .unwrap_or("");
        return Err(match book.is_empty() {
            true => OTHER_WORKBOOK.to_string(),
            false => format!("{OTHER_WORKBOOK} ({book})"),
        });
    }
    let first = ctx
        .sheets
        .get(entry.first as usize)
        .ok_or("a reference to a sheet the file does not contain")?;
    let last = ctx
        .sheets
        .get(entry.last as usize)
        .ok_or("a reference to a sheet the file does not contain")?;
    let name = match entry.first == entry.last {
        true => first.clone(),
        false => format!("{first}:{last}"),
    };
    Ok(format!("{}!", quote_sheet(&name)))
}

/// A sheet name as a formula must write it: bare when it is a plain word,
/// quoted, with its own quotes doubled, when it is not.
pub fn quote_sheet(name: &str) -> String {
    let plain = !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    match plain {
        true => name.to_string(),
        false => format!("'{}'", name.replace('\'', "''")),
    }
}

/// The text of a BIFF error code, where it has one.
pub fn error_from_biff(code: u8) -> Option<CellError> {
    match code {
        0x00 => Some(CellError::Null),
        0x07 => Some(CellError::Div0),
        0x0F => Some(CellError::Value),
        0x17 => Some(CellError::Ref),
        0x1D => Some(CellError::Name),
        0x24 => Some(CellError::Num),
        0x2A => Some(CellError::NotAvailable),
        _ => None,
    }
}

/// The reason a reference into another workbook is refused. The file name of
/// that workbook, when the file states it, follows in parentheses.
pub const OTHER_WORKBOOK: &str = "a reference into another workbook";

/// Marks a function whose argument count the file states on each call.
const VARIADIC: u8 = 255;

fn function(id: u16) -> Result<(&'static str, u8), String> {
    FUNCTIONS
        .iter()
        .find(|(known, _, _)| *known == id)
        .map(|&(_, name, arity)| (name, arity))
        .ok_or_else(|| format!("the function with id {id}, which the reader does not name"))
}

/// The function table: id, name and fixed argument count (or [`VARIADIC`]).
///
/// Every id here was confirmed against a LibreOffice-written `.xls` whose
/// formulas call that function (`tests/xls_import.rs`). An id that is not here is
/// refused, which keeps the cached value, rather than guessed. A function that
/// is missing from the table is still reported by name when a later version of
/// the table adds it.
const FUNCTIONS: &[(u16, &str, u8)] = &[
    (0, "COUNT", VARIADIC),
    (1, "IF", VARIADIC),
    (2, "ISNA", 1),
    (3, "ISERROR", 1),
    (4, "SUM", VARIADIC),
    (5, "AVERAGE", VARIADIC),
    (6, "MIN", VARIADIC),
    (7, "MAX", VARIADIC),
    (8, "ROW", VARIADIC),
    (9, "COLUMN", VARIADIC),
    (10, "NA", 0),
    (15, "SIN", 1),
    (16, "COS", 1),
    (17, "TAN", 1),
    (18, "ATAN", 1),
    (19, "PI", 0),
    (20, "SQRT", 1),
    (21, "EXP", 1),
    (22, "LN", 1),
    (23, "LOG10", 1),
    (24, "ABS", 1),
    (25, "INT", 1),
    (26, "SIGN", 1),
    (27, "ROUND", 2),
    (28, "LOOKUP", VARIADIC),
    (29, "INDEX", VARIADIC),
    (30, "REPT", 2),
    (31, "MID", 3),
    (32, "LEN", 1),
    (33, "VALUE", 1),
    (34, "TRUE", 0),
    (35, "FALSE", 0),
    (36, "AND", VARIADIC),
    (37, "OR", VARIADIC),
    (38, "NOT", 1),
    (39, "MOD", 2),
    (48, "TEXT", 2),
    (64, "MATCH", VARIADIC),
    (65, "DATE", 3),
    (66, "TIME", 3),
    (67, "DAY", 1),
    (68, "MONTH", 1),
    (69, "YEAR", 1),
    (70, "WEEKDAY", VARIADIC),
    (71, "HOUR", 1),
    (72, "MINUTE", 1),
    (73, "SECOND", 1),
    (74, "NOW", 0),
    (76, "ROWS", 1),
    (77, "COLUMNS", 1),
    (82, "SEARCH", VARIADIC),
    (97, "ATAN2", 2),
    (98, "ASIN", 1),
    (99, "ACOS", 1),
    (100, "CHOOSE", VARIADIC),
    (101, "HLOOKUP", VARIADIC),
    (102, "VLOOKUP", VARIADIC),
    (109, "LOG", VARIADIC),
    (111, "CHAR", 1),
    (112, "LOWER", 1),
    (113, "UPPER", 1),
    (114, "PROPER", 1),
    (115, "LEFT", VARIADIC),
    (116, "RIGHT", VARIADIC),
    (117, "EXACT", 2),
    (118, "TRIM", 1),
    (119, "REPLACE", 4),
    (120, "SUBSTITUTE", VARIADIC),
    (121, "CODE", 1),
    (124, "FIND", VARIADIC),
    (126, "ISERR", 1),
    (127, "ISTEXT", 1),
    (128, "ISNUMBER", 1),
    (129, "ISBLANK", 1),
    (130, "T", 1),
    (131, "N", 1),
    (140, "DATEVALUE", 1),
    (141, "TIMEVALUE", 1),
    (169, "COUNTA", VARIADIC),
    (183, "PRODUCT", VARIADIC),
    (184, "FACT", 1),
    (12, "STDEV", VARIADIC),
    (46, "VAR", VARIADIC),
    (190, "ISNONTEXT", 1),
    (197, "TRUNC", VARIADIC),
    (198, "ISLOGICAL", 1),
    (221, "TODAY", 0),
    (227, "MEDIAN", VARIADIC),
    (228, "SUMPRODUCT", VARIADIC),
    (285, "FLOOR", 2),
    (288, "CEILING", 2),
    (321, "SUMSQ", VARIADIC),
    (325, "LARGE", 2),
    (336, "CONCATENATE", VARIADIC),
    (337, "POWER", 2),
    (342, "RADIANS", 1),
    (343, "DEGREES", 1),
    (345, "SUMIF", VARIADIC),
    (346, "COUNTIF", 2),
    (347, "COUNTBLANK", 1),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx<'a>(
        sheets: &'a [String],
        externs: &'a [ExternSheet],
        names: &'a [Option<String>],
    ) -> Context<'a> {
        Context {
            sheets,
            externs,
            supbook_internal: &[true],
            supbook_names: &[],
            names,
        }
    }

    fn run(tokens: &[u8]) -> Result<String, String> {
        let sheets = vec!["Data".to_string(), "My Sheet".to_string()];
        let externs = [
            ExternSheet {
                book: 0,
                first: 0,
                last: 0,
            },
            ExternSheet {
                book: 0,
                first: 1,
                last: 1,
            },
        ];
        let names = [
            Some("Rate".to_string()),
            None,
            Some("_xlfn.IFERROR".to_string()),
        ];
        decode(tokens, Some((4, 4)), &ctx(&sheets, &externs, &names))
    }

    /// A function added after Excel 97 is a PtgFuncVar with tab 0xFF, whose
    /// first operand is a PtgName for its `_xlfn.` placeholder.
    #[test]
    fn a_user_defined_function_is_named_by_its_placeholder() {
        // IFERROR(1,0): name, two arguments, cparams 3.
        assert_eq!(
            run(&[
                0x23, 3, 0, 0, 0, 0x1E, 1, 0, 0x1E, 0, 0, 0x22, 3, 0xFF, 0x00
            ])
            .unwrap(),
            "IFERROR(1,0)"
        );
        // A placeholder left standing alone is not a value.
        assert!(run(&[0x23, 3, 0, 0, 0]).is_err());
        // A placeholder that is not a function name is refused.
        let sheets: [String; 0] = [];
        let names = [Some("_xlfn.A B".to_string())];
        assert!(decode(
            &[0x23, 1, 0, 0, 0, 0x1E, 1, 0, 0x22, 2, 0xFF, 0x00],
            None,
            &ctx(&sheets, &[], &names)
        )
        .is_err());
    }

    /// `B2*3` as LibreOffice writes it: a `PtgRef` to B2, `PtgInt` 3, `PtgMul`.
    #[test]
    fn a_product_of_a_reference_and_a_constant() {
        assert_eq!(
            run(&[0x44, 1, 0, 1, 0xC0, 0x1E, 3, 0, 0x05]).unwrap(),
            "B2*3"
        );
    }

    /// The same product stored as a shared formula: a relative reference whose
    /// column offset is a signed byte, four cells to the left of the cell.
    #[test]
    fn a_shared_formula_resolves_against_its_own_cell() {
        // Row offset 0, column offset -4 (0xFC in the low byte), both relative.
        let text = decode(
            &[0x4C, 0, 0, 0xFC, 0xC0, 0x1E, 3, 0, 0x05],
            Some((1, 5)),
            &ctx(&[], &[], &[]),
        );
        assert_eq!(text.unwrap(), "B2*3");
    }

    /// A relative reference with no cell to be relative to is refused.
    #[test]
    fn a_relative_reference_without_a_cell_is_refused() {
        let sheets: [String; 0] = [];
        let text = decode(
            &[0x4C, 0, 0, 0, 0xC0],
            None,
            &ctx(&sheets, &[], &[]),
        );
        assert!(text.is_err());
    }

    #[test]
    fn precedence_adds_only_the_brackets_that_change_the_parse() {
        // (1+2)*3
        assert_eq!(
            run(&[0x1E, 1, 0, 0x1E, 2, 0, 0x03, 0x1E, 3, 0, 0x05]).unwrap(),
            "(1+2)*3"
        );
        // 1+2*3 needs no brackets at all.
        assert_eq!(
            run(&[0x1E, 1, 0, 0x1E, 2, 0, 0x1E, 3, 0, 0x05, 0x03]).unwrap(),
            "1+2*3"
        );
        // 1+(2+3) keeps its brackets on the right, where they matter.
        assert_eq!(
            run(&[0x1E, 1, 0, 0x1E, 2, 0, 0x1E, 3, 0, 0x03, 0x03]).unwrap(),
            "1+(2+3)"
        );
        // Written back as (1+2)*3 by PtgParen, the brackets are kept.
        assert_eq!(
            run(&[0x1E, 1, 0, 0x1E, 2, 0, 0x03, 0x15, 0x1E, 3, 0, 0x05]).unwrap(),
            "(1+2)*3"
        );
    }

    #[test]
    fn negation_binds_tighter_than_power() {
        // -2^2 as "(-2)^2": negation then power.
        assert_eq!(
            run(&[0x1E, 2, 0, 0x13, 0x1E, 2, 0, 0x07]).unwrap(),
            "-2^2"
        );
        // -(2^2): power then negation, where the brackets are needed.
        assert_eq!(
            run(&[0x1E, 2, 0, 0x1E, 2, 0, 0x07, 0x13]).unwrap(),
            "-(2^2)"
        );
    }

    #[test]
    fn strings_double_their_quotes() {
        assert_eq!(
            run(&[0x17, 3, 0, b'b', b'i', b'g']).unwrap(),
            "\"big\""
        );
        assert_eq!(
            run(&[0x17, 1, 0, b'"']).unwrap(),
            "\"\"\"\""
        );
    }

    #[test]
    fn a_three_dimensional_reference_names_its_sheet() {
        // Calc!A1 with the second EXTERNSHEET entry; a space forces quotes.
        assert_eq!(
            run(&[0x3A, 1, 0, 0, 0, 0, 0xC0]).unwrap(),
            "'My Sheet'!A1"
        );
        assert_eq!(
            run(&[0x3A, 0, 0, 0, 0, 0, 0xC0]).unwrap(),
            "Data!A1"
        );
    }

    #[test]
    fn a_defined_name_is_its_name_and_an_unread_one_is_refused() {
        assert_eq!(run(&[0x23, 1, 0, 0, 0]).unwrap(), "Rate");
        assert!(run(&[0x23, 2, 0, 0, 0]).is_err());
        assert!(run(&[0x23, 9, 0, 0, 0]).is_err());
    }

    #[test]
    fn a_function_is_named_by_its_id_and_its_arguments_counted() {
        // IF(A1,1,2) as PtgFuncVar with three arguments.
        let text = run(&[
            0x44, 0, 0, 0, 0xC0, 0x1E, 1, 0, 0x1E, 2, 0, 0x42, 3, 1, 0,
        ])
        .unwrap();
        assert_eq!(text, "IF(A1,1,2)");
        // ABS as a fixed-argument call.
        assert_eq!(run(&[0x1E, 3, 0, 0x13, 0x41, 24, 0]).unwrap(), "ABS(-3)");
    }

    #[test]
    fn an_unknown_function_or_token_is_refused_not_guessed() {
        assert!(run(&[0x1E, 1, 0, 0x41, 0xFF, 0x7F]).is_err());
        assert!(run(&[0x39, 0, 0, 0, 0, 0]).is_err());
        assert!(run(&[0x20, 0, 0, 0, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn a_truncated_token_is_refused_rather_than_read_past_the_end() {
        for length in 0..9 {
            let tokens = [0x1F, 1, 2, 3, 4, 5, 6, 7, 8];
            let _ = run(&tokens[..length]);
        }
        assert!(run(&[0x1F, 1, 2]).is_err());
    }

    #[test]
    fn sum_of_one_operand_is_written_as_sum() {
        assert_eq!(
            run(&[0x44, 1, 0, 1, 0xC0, 0x19, 0x10, 0, 0]).unwrap(),
            "SUM(B2)"
        );
    }
}
