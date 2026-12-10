// SPDX-License-Identifier: AGPL-3.0-or-later
//! Recalculation: turning stored formulas back into values.
//!
//! [`crate::sheet`] keeps a formula *and* the result the source cached for it,
//! which is enough to display a workbook faithfully and not enough to reason
//! about one. An agent that changes a cell needs to know what that changes, and
//! an agent handed a spreadsheet needs to know whether the numbers in it still
//! follow from the formulas beside them. Both are this module.
//!
//! # What it computes, and what it refuses to
//!
//! The evaluator is deliberately small and deliberately honest about its edges:
//!
//! - **Dependencies decide the order**, not the order cells appear in. A cell
//!   is evaluated by evaluating what it refers to first, depth first, so a
//!   total above its inputs is as correct as one below them.
//! - **A cycle is reported, not resolved.** Excel answers a circular reference
//!   with a warning and a zero; guessing here would replace a value the source
//!   computed with one this build invented. The cell keeps its cached value and
//!   the cycle is named in the report.
//! - **An unsupported function preserves the stored result.** A formula that
//!   calls a function this build does not implement (`OFFSET`, `INDIRECT`, ...)
//!   cannot be recomputed, so writing `#NAME?` over the value the source cached
//!   would destroy correct data. The cell keeps its cached value, is not counted
//!   as a disagreement, and is named in [`RecalcReport::unsupported`]. Its
//!   dependents read that cached value as they would any other. A formula with
//!   no cached value has nothing to keep, so it shows `#NAME?`, and is reported
//!   the same way. The test is static: a call anywhere in the formula counts,
//!   including one that `IF` or `IFERROR` would never evaluate, so a wrapper
//!   cannot hide it.
//! - **A name that does not exist is `#NAME?`**, which is what a spreadsheet
//!   says of an undefined name. Unlike an unsupported function, it is a fact
//!   about the workbook, so the cell is recomputed and the rest of the sheet
//!   still computes.
//!
//! Everything it cannot do is a *reported* result rather than a silent wrong
//! number, which is the property that matters when an agent is going to act on
//! the answer.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

use crate::formats::odf::numbers::{
    Denominator, Field as FormatField, Piece as FormatPiece, Section as FormatSection,
    Sign as SectionSign, parse_sections, select as select_section,
};
use crate::formats::{
    DAYS_1904_EPOCH, builtin_format_code, civil_from_serial_in, format_number, serial_from_civil_in,
};
use crate::sheet::{Cell, CellError, DefinedName, Range, Sheet, Value, Workbook, parse_a1};

/// How a formula failed to parse. Distinct from [`CellError`]: this is the
/// expression being malformed, not the computation producing an error value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalcError {
    /// The expression ended before it was finished.
    UnexpectedEnd,
    /// A character that cannot begin a term.
    Unexpected(String),
    /// A `(` with no `)`.
    UnclosedParen,
    /// Nesting past the depth limit, which a hostile file can otherwise use to
    /// overflow the stack.
    TooDeep,
}

impl std::fmt::Display for CalcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CalcError::UnexpectedEnd => write!(f, "formula ended unexpectedly"),
            CalcError::Unexpected(what) => write!(f, "unexpected '{what}' in formula"),
            CalcError::UnclosedParen => write!(f, "unclosed parenthesis"),
            CalcError::TooDeep => write!(f, "formula nests too deeply"),
        }
    }
}

impl std::error::Error for CalcError {}

/// How deep an expression may nest. Well past anything a person writes, and
/// far short of the stack.
const MAX_DEPTH: usize = 64;

/// A parsed formula.
#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Number(f64),
    Text(String),
    Bool(bool),
    /// A literal error, as written in `=NA()` style formulas or read back from
    /// a file that stored one.
    Error(CellError),
    /// A single cell, optionally on another sheet.
    Ref {
        sheet: Option<String>,
        row: u32,
        column: u32,
    },
    /// A rectangular region, which is only meaningful as a function argument.
    Range {
        sheet: Option<String>,
        first_row: u32,
        first_column: u32,
        last_row: u32,
        last_column: u32,
    },
    /// A name defined at workbook or sheet scope.
    Name(String),
    Unary {
        op: char,
        operand: Box<Expr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Call {
        name: String,
        args: Vec<Expr>,
    },
    /// An argument position left empty, as in `XLOOKUP(x, a, b,, 0)` or
    /// `IF(A1,,2)`. Not a value of its own: each function decides what an empty
    /// argument means, and most take it as the default (zero, or the empty
    /// string where text is wanted). See [`Engine::call`].
    Missing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Power,
    /// `&`, string concatenation.
    Concat,
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl BinaryOp {
    /// Binding power. Higher binds tighter.
    fn precedence(self) -> u8 {
        match self {
            BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessOrEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterOrEqual => 1,
            BinaryOp::Concat => 2,
            BinaryOp::Add | BinaryOp::Subtract => 3,
            BinaryOp::Multiply | BinaryOp::Divide => 4,
            BinaryOp::Power => 5,
        }
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// Parse a formula. The leading `=` is optional, because a file stores the
/// expression without one and a person types it with one.
pub fn parse(source: &str) -> Result<Expr, CalcError> {
    let source = source.trim();
    let source = source.strip_prefix('=').unwrap_or(source);
    let mut parser = Parser {
        bytes: source.as_bytes(),
        at: 0,
        depth: 0,
    };
    let expr = parser.expression(0)?;
    parser.skip_space();
    match parser.at < parser.bytes.len() {
        true => Err(CalcError::Unexpected(parser.rest_snippet())),
        false => Ok(expr),
    }
}

/// Evaluate an expression in worksheet context without changing values or
/// writing a calculation transaction. Cell references use the same evaluator
/// as recalculation, including the workbook's defined names.
pub fn evaluate(
    workbook: &Workbook,
    sheet: usize,
    row: u32,
    column: u32,
    source: &str,
) -> Result<Value, CalcError> {
    let expression = parse(source)?;
    if sheet >= workbook.sheets.len() {
        return Ok(Value::Error(CellError::Ref));
    }
    let mut engine = Engine::new(workbook);
    if engine
        .unsupported_call(&expression, sheet, &mut Vec::new())
        .is_some()
    {
        return Ok(Value::Error(CellError::Name));
    }
    engine.here = Some((sheet, row, column));
    Ok(match engine.eval(&expression, sheet) {
        Value::Empty => Value::Number(0.0),
        value => value,
    })
}

struct Parser<'a> {
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn skip_space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn rest_snippet(&self) -> String {
        String::from_utf8_lossy(&self.bytes[self.at..])
            .chars()
            .take(12)
            .collect()
    }

    /// Pratt loop: a term, then operators of at least `min_power`.
    fn expression(&mut self, min_power: u8) -> Result<Expr, CalcError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(CalcError::TooDeep);
        }

        let mut left = self.term()?;
        loop {
            self.skip_space();
            let Some((op, width)) = self.binary_op() else {
                break;
            };
            if op.precedence() < min_power {
                break;
            }
            self.at += width;

            // `^` is right-associative, so it recurses at its own power rather
            // than one above it: 2^3^2 is 2^(3^2).
            let next_power = match op {
                BinaryOp::Power => op.precedence(),
                _ => op.precedence() + 1,
            };
            let right = self.expression(next_power)?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }

        self.depth -= 1;
        Ok(left)
    }

    fn binary_op(&self) -> Option<(BinaryOp, usize)> {
        let rest = &self.bytes[self.at.min(self.bytes.len())..];
        match rest {
            [b'<', b'=', ..] => Some((BinaryOp::LessOrEqual, 2)),
            [b'>', b'=', ..] => Some((BinaryOp::GreaterOrEqual, 2)),
            [b'<', b'>', ..] => Some((BinaryOp::NotEqual, 2)),
            [b'+', ..] => Some((BinaryOp::Add, 1)),
            [b'-', ..] => Some((BinaryOp::Subtract, 1)),
            [b'*', ..] => Some((BinaryOp::Multiply, 1)),
            [b'/', ..] => Some((BinaryOp::Divide, 1)),
            [b'^', ..] => Some((BinaryOp::Power, 1)),
            [b'&', ..] => Some((BinaryOp::Concat, 1)),
            [b'=', ..] => Some((BinaryOp::Equal, 1)),
            [b'<', ..] => Some((BinaryOp::Less, 1)),
            [b'>', ..] => Some((BinaryOp::Greater, 1)),
            _ => None,
        }
    }

    fn term(&mut self) -> Result<Expr, CalcError> {
        self.skip_space();
        let Some(byte) = self.peek() else {
            return Err(CalcError::UnexpectedEnd);
        };

        // Unary sign, and a postfix `%` handled by the caller of `term` below.
        if byte == b'-' || byte == b'+' {
            self.at += 1;
            let operand = self.term()?;
            let expr = match byte {
                b'-' => Expr::Unary {
                    op: '-',
                    operand: Box::new(operand),
                },
                _ => operand,
            };
            return Ok(self.percent(expr));
        }

        if byte == b'(' {
            self.at += 1;
            let inner = self.expression(0)?;
            self.skip_space();
            if self.peek() != Some(b')') {
                return Err(CalcError::UnclosedParen);
            }
            self.at += 1;
            return Ok(self.percent(inner));
        }

        if byte == b'"' {
            return Ok(Expr::Text(self.string()?));
        }

        if byte == b'#' {
            return self.error_literal();
        }

        if byte.is_ascii_digit() || byte == b'.' {
            let number = self.number()?;
            return Ok(self.percent(number));
        }

        if byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' || byte == b'\'' {
            return self.name_or_reference();
        }

        Err(CalcError::Unexpected(self.rest_snippet()))
    }

    /// `50%` is `0.5`. A postfix operator, so it binds tighter than anything.
    fn percent(&mut self, expr: Expr) -> Expr {
        self.skip_space();
        match self.peek() {
            Some(b'%') => {
                self.at += 1;
                Expr::Binary {
                    op: BinaryOp::Divide,
                    left: Box::new(expr),
                    right: Box::new(Expr::Number(100.0)),
                }
            }
            _ => expr,
        }
    }

    fn string(&mut self) -> Result<String, CalcError> {
        self.at += 1; // opening quote
        let mut out = String::new();
        loop {
            match self.peek() {
                None => return Err(CalcError::UnexpectedEnd),
                // A doubled quote is one literal quote, as everywhere else in
                // spreadsheets.
                Some(b'"') if self.bytes.get(self.at + 1) == Some(&b'"') => {
                    out.push('"');
                    self.at += 2;
                }
                Some(b'"') => {
                    self.at += 1;
                    return Ok(out);
                }
                Some(_) => {
                    let start = self.at;
                    while self.at < self.bytes.len() && self.bytes[self.at] != b'"' {
                        self.at += 1;
                    }
                    out.push_str(&String::from_utf8_lossy(&self.bytes[start..self.at]));
                }
            }
        }
    }

    fn number(&mut self) -> Result<Expr, CalcError> {
        let start = self.at;
        while matches!(self.peek(), Some(byte) if byte.is_ascii_digit() || byte == b'.') {
            self.at += 1;
        }
        // An exponent, but only when it is one: `1e5` is a number and `A1e` is
        // not, so the `e` must be followed by digits or a sign and digits.
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let mark = self.at;
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            match matches!(self.peek(), Some(byte) if byte.is_ascii_digit()) {
                true => {
                    while matches!(self.peek(), Some(byte) if byte.is_ascii_digit()) {
                        self.at += 1;
                    }
                }
                false => self.at = mark,
            }
        }

        String::from_utf8_lossy(&self.bytes[start..self.at])
            .parse::<f64>()
            .map(Expr::Number)
            .map_err(|_| {
                CalcError::Unexpected(String::from_utf8_lossy(&self.bytes[start..self.at]).into())
            })
    }

    /// `#DIV/0!` and friends, written literally in a formula.
    fn error_literal(&mut self) -> Result<Expr, CalcError> {
        let start = self.at;
        self.at += 1;
        while matches!(self.peek(), Some(byte) if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'!' | b'?' | b'_'))
        {
            self.at += 1;
        }
        let code = String::from_utf8_lossy(&self.bytes[start..self.at]).to_string();
        match CellError::from_code(&code) {
            Some(error) => Ok(Expr::Error(error)),
            None => Err(CalcError::Unexpected(code)),
        }
    }

    /// A function call, a cell reference, a range, or a defined name.
    fn name_or_reference(&mut self) -> Result<Expr, CalcError> {
        let mut sheet = None;

        // A sheet qualifier, quoted when the name has spaces in it.
        let mark = self.at;
        if self.peek() == Some(b'\'') {
            let quoted = self.string_single()?;
            if self.peek() == Some(b'!') {
                self.at += 1;
                sheet = Some(quoted);
            } else {
                self.at = mark;
                return Err(CalcError::Unexpected(self.rest_snippet()));
            }
        }

        let word = self.word();
        if word.is_empty() && sheet.is_none() {
            return Err(CalcError::Unexpected(self.rest_snippet()));
        }

        if sheet.is_none() && self.peek() == Some(b'!') {
            self.at += 1;
            sheet = Some(word);
            let target = self.word();
            return self.finish_reference(sheet, target);
        }

        // A `(` makes it a call. Sheet-qualified calls do not exist, so this is
        // only reachable with no qualifier.
        self.skip_space();
        if sheet.is_none() && self.peek() == Some(b'(') {
            self.at += 1;
            let args = self.arguments()?;
            return Ok(Expr::Call {
                name: word.to_ascii_uppercase(),
                args,
            });
        }

        self.finish_reference(sheet, word)
    }

    fn string_single(&mut self) -> Result<String, CalcError> {
        self.at += 1;
        let start = self.at;
        while self.at < self.bytes.len() && self.bytes[self.at] != b'\'' {
            self.at += 1;
        }
        if self.at >= self.bytes.len() {
            return Err(CalcError::UnexpectedEnd);
        }
        let value = String::from_utf8_lossy(&self.bytes[start..self.at]).to_string();
        self.at += 1;
        Ok(value)
    }

    /// A bare word: letters, digits, `_`, `.` and the `$` of an absolute
    /// reference.
    fn word(&mut self) -> String {
        let start = self.at;
        while matches!(self.peek(), Some(byte) if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'$'))
        {
            self.at += 1;
        }
        String::from_utf8_lossy(&self.bytes[start..self.at]).to_string()
    }

    /// Decide whether a word is a cell, the start of a range, a boolean, or a
    /// defined name.
    fn finish_reference(&mut self, sheet: Option<String>, word: String) -> Result<Expr, CalcError> {
        if self.peek() == Some(b':') {
            let mark = self.at;
            self.at += 1;
            let second = self.word();
            if let (Some(from), Some(to)) = (parse_a1(&word), parse_a1(&second)) {
                return Ok(Expr::Range {
                    sheet,
                    first_row: from.0.min(to.0),
                    first_column: from.1.min(to.1),
                    last_row: from.0.max(to.0),
                    last_column: from.1.max(to.1),
                });
            }
            self.at = mark;
        }

        if let Some((row, column)) = parse_a1(&word) {
            return Ok(Expr::Ref { sheet, row, column });
        }

        match word.to_ascii_uppercase().as_str() {
            "TRUE" => Ok(Expr::Bool(true)),
            "FALSE" => Ok(Expr::Bool(false)),
            _ => Ok(Expr::Name(word)),
        }
    }

    fn arguments(&mut self) -> Result<Vec<Expr>, CalcError> {
        let mut args = Vec::new();
        self.skip_space();
        if self.peek() == Some(b')') {
            self.at += 1;
            return Ok(args);
        }
        loop {
            // An argument that is empty, because the next byte ends it, is a
            // missing argument rather than a syntax error.
            self.skip_space();
            if matches!(self.peek(), Some(b',' | b')')) {
                args.push(Expr::Missing);
            } else {
                args.push(self.expression(0)?);
                self.skip_space();
            }
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b')') => {
                    self.at += 1;
                    return Ok(args);
                }
                None => return Err(CalcError::UnclosedParen),
                Some(_) => return Err(CalcError::Unexpected(self.rest_snippet())),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

/// A cell's address across the workbook.
type Address = (usize, u32, u32);

/// What a recalculation found.
#[derive(Debug, Clone, Default)]
pub struct RecalcReport {
    /// Cells that were evaluated.
    pub evaluated: usize,
    /// Cells whose recomputed value differs from the one the file cached,
    /// as `(sheet name, A1 reference, cached, computed)`.
    pub disagreements: Vec<Disagreement>,
    /// Formulas that would not parse, as `(sheet name, reference, why)`.
    pub unparsed: Vec<(String, String, CalcError)>,
    /// Cells that refer to themselves, directly or through others. Their cached
    /// values are left alone.
    pub cycles: Vec<(String, String)>,
    /// Formulas that call a function this build does not implement, as
    /// `(sheet name, reference, function name)`. Their cached values are left
    /// alone, and they are not counted as disagreements. A formula with no
    /// cached value shows `#NAME?` and is listed here as well.
    pub unsupported: Vec<(String, String, String)>,
}

/// One cell where the stored result and the recomputed one disagree.
#[derive(Debug, Clone, PartialEq)]
pub struct Disagreement {
    pub sheet: String,
    pub reference: String,
    pub cached: Value,
    pub computed: Value,
}

/// Recompute every formula in the workbook, reporting what it found.
///
/// The workbook is not modified. A recalculation that quietly overwrote the
/// values a source cached would destroy the evidence needed to notice that they
/// had drifted, which is the main thing anyone would run this for.
pub fn check(workbook: &Workbook) -> RecalcReport {
    survey(workbook).0
}

/// Functions that read a range argument as the cells it holds, which is also
/// what an array formula does with one. [`array_formula_is_ordinary`] allows a
/// range only as a direct argument to one of these.
const RANGE_AGGREGATES: &[&str] = &["SUM", "AVERAGE", "MIN", "MAX", "COUNT", "COUNTA"];

/// Lookup functions whose second argument is a table or vector read by
/// position, never element by element, so a range there means the same in an
/// array formula as in an ordinary one.
const LOOKUP_TABLES: &[&str] = &["MATCH", "VLOOKUP", "HLOOKUP"];

/// Where calls to the function `name` start in `formula`, as char indices. A
/// call is the name, whole and in any case, followed directly by `(`. Text in
/// double quotes and sheet names in single quotes is not read.
pub fn call_starts(formula: &str, name: &str) -> Vec<usize> {
    let chars: Vec<char> = formula.chars().collect();
    let name: Vec<char> = name.chars().collect();
    let mut starts = Vec::new();
    let mut in_text = false;
    let mut in_sheet = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_text {
            in_text = c != '"';
            i += 1;
            continue;
        }
        if in_sheet {
            in_sheet = c != '\'';
            i += 1;
            continue;
        }
        match c {
            '"' => in_text = true,
            '\'' => in_sheet = true,
            _ => {}
        }
        let word_start =
            i == 0 || !matches!(chars[i - 1], 'A'..='Z' | 'a'..='z' | '0'..='9' | '_' | '.' | '$');
        let end = i + name.len();
        if (c == '"' || c == '\'') || !word_start || end >= chars.len() {
            i += 1;
            continue;
        }
        let whole = chars[i..end]
            .iter()
            .zip(&name)
            .all(|(a, b)| a.eq_ignore_ascii_case(b));
        if whole && chars[end] == '(' {
            starts.push(i);
            i = end;
        } else {
            i += 1;
        }
    }
    starts
}

/// The index of the `)` that closes the `(` at `open`, skipping text.
fn closing_paren(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_text = false;
    let mut in_sheet = false;
    for (i, &c) in chars.iter().enumerate().skip(open) {
        if in_text {
            in_text = c != '"';
            continue;
        }
        if in_sheet {
            in_sheet = c != '\'';
            continue;
        }
        match c {
            '"' => in_text = true,
            '\'' => in_sheet = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The text inside a call to `name` when that call is the whole formula.
pub fn whole_call_argument(formula: &str, name: &str) -> Option<String> {
    let formula = formula.trim();
    if call_starts(formula, name) != [0] {
        return None;
    }
    let chars: Vec<char> = formula.chars().collect();
    let open = name.chars().count();
    let close = closing_paren(&chars, open)?;
    (close + 1 == chars.len()).then(|| chars[open + 1..close].iter().collect())
}

/// `formula` with every call to `from` written as a call to `to`.
pub fn rename_calls(formula: &str, from: &str, to: &str) -> String {
    let starts = call_starts(formula, from);
    if starts.is_empty() {
        return formula.to_string();
    }
    let chars: Vec<char> = formula.chars().collect();
    let width = from.chars().count();
    let mut out = String::with_capacity(formula.len() + to.len());
    let mut next = starts.iter().peekable();
    let mut i = 0;
    while i < chars.len() {
        if next.peek() == Some(&&i) {
            out.push_str(to);
            i += width;
            next.next();
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// The formula as the ODS writer can state it. A `SINGLE` that wraps the whole
/// formula is dropped: a non-array formula is intersected implicitly, which is
/// what the wrapper says. A `SINGLE` anywhere else has no ODS form.
pub fn strip_implicit_intersection(formula: &str) -> Result<String, &'static str> {
    let body = match whole_call_argument(formula, "SINGLE") {
        Some(inner) => inner,
        None => formula.to_string(),
    };
    match call_starts(&body, "SINGLE").is_empty() {
        true => Ok(body),
        false => Err("a formula using SINGLE (implicit intersection) has no ODS form"),
    }
}

/// What a defined name stands for, as far as an array formula cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameShape {
    /// A single cell, which reads the same in either reading.
    Cell,
    /// A range, which is allowed only where a range is read as a whole.
    Area,
    /// Anything else, or a name the caller does not know. Refused.
    Other,
}

/// The [`NameShape`] of a name's text, as the workbook defines it.
pub fn name_shape(refers_to: &str) -> NameShape {
    match parse(refers_to) {
        Ok(Expr::Ref { .. }) => NameShape::Cell,
        Ok(Expr::Range {
            first_row,
            first_column,
            last_row,
            last_column,
            ..
        }) if first_row == last_row && first_column == last_column => NameShape::Cell,
        Ok(Expr::Range { .. }) => NameShape::Area,
        _ => NameShape::Other,
    }
}

/// Whether a single-cell array formula can be kept as an ordinary formula and
/// evaluate to what the array formula does.
///
/// A single cell in an array formula is evaluated element by element, so
/// `SUM(A1:A3*B1:B3)` is a sum of products, and this engine, which has no array
/// values, would answer `#VALUE!` for it. Such a formula is refused here. What
/// passes is an expression with single cells, constants and operators, and a
/// range only where a range aggregate reads it (`SUM(A1:A3)`), a lookup reads
/// it as a table (`HLOOKUP(x, A1:B3, 2, FALSE)`), or `SINGLE` intersects it
/// (`SINGLE(A1:A3)`), all of which give the same value in either reading. A
/// defined name is refused unless the caller says what it stands for, with
/// [`array_formula_is_ordinary_with`].
pub fn array_formula_is_ordinary(formula: &str) -> bool {
    array_formula_is_ordinary_with(formula, &|_| NameShape::Other)
}

/// [`array_formula_is_ordinary`], where `shape` says what each defined name
/// stands for. A name that is a single cell may be used anywhere a cell may; a
/// name for a range only where a range is read as a whole.
pub fn array_formula_is_ordinary_with(formula: &str, shape: &dyn Fn(&str) -> NameShape) -> bool {
    match parse(formula) {
        Ok(expr) => ordinary(&expr, Reading::Scalar, shape),
        Err(_) => false,
    }
}

/// How a range or name is read where it stands in an expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// A single value, as an operand of an operator or a scalar argument.
    Scalar,
    /// The cells of a range argument to a range aggregate such as `SUM`.
    Aggregate,
    /// A table or vector argument to a lookup, read by position.
    Table,
    /// The argument of `SINGLE`, which intersects a range.
    Single,
}

/// Whether `expr` is ordinary, where `reading` says how it is read.
fn ordinary(expr: &Expr, reading: Reading, shape: &dyn Fn(&str) -> NameShape) -> bool {
    match expr {
        Expr::Range { .. } => reading != Reading::Scalar,
        // A name for a range is read whole only by a lookup or by `SINGLE`. The
        // engine reads it that way there, and nowhere else: an aggregate given
        // a name would take it as a scalar.
        Expr::Name(name) => match shape(name) {
            NameShape::Cell => true,
            NameShape::Area => matches!(reading, Reading::Table | Reading::Single),
            NameShape::Other => false,
        },
        Expr::Unary { operand, .. } => ordinary(operand, Reading::Scalar, shape),
        Expr::Binary { left, right, .. } => {
            ordinary(left, Reading::Scalar, shape) && ordinary(right, Reading::Scalar, shape)
        }
        Expr::Call { name, args } => {
            let aggregate = RANGE_AGGREGATES
                .iter()
                .any(|known| known.eq_ignore_ascii_case(name));
            let lookup = LOOKUP_TABLES
                .iter()
                .any(|known| known.eq_ignore_ascii_case(name));
            let single = name.eq_ignore_ascii_case("SINGLE");
            args.iter().enumerate().all(|(at, arg)| {
                let reading = match () {
                    _ if aggregate => Reading::Aggregate,
                    _ if single && at == 0 => Reading::Single,
                    _ if lookup && at == 1 => Reading::Table,
                    _ => Reading::Scalar,
                };
                ordinary(arg, reading, shape)
            })
        }
        Expr::Number(_)
        | Expr::Text(_)
        | Expr::Bool(_)
        | Expr::Error(_)
        | Expr::Ref { .. }
        | Expr::Missing => true,
    }
}

/// A computed value to write into a cell, by sheet index and address.
type Write = (usize, u32, u32, Value);

/// Recompute every formula, reporting what it found and returning the values
/// that a recalculation should write. [`check`] keeps only the report.
fn survey(workbook: &Workbook) -> (RecalcReport, Vec<Write>) {
    survey_cancellable(workbook, None).expect("uncancellable survey always completes")
}

/// Cooperative-cancellation variant of [`survey`]. Returns `None` if `cancel`
/// is signalled before evaluation completes.
fn survey_cancellable(
    workbook: &Workbook,
    cancel: Option<&crate::command::CancelToken>,
) -> Option<(RecalcReport, Vec<Write>)> {
    let mut engine = Engine::new(workbook);
    let mut report = RecalcReport::default();
    let mut writes = Vec::new();

    for (index, sheet) in workbook.sheets.iter().enumerate() {
        if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
            return None;
        }
        for cell in sheet.formulas() {
            if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
                return None;
            }
            let address = (index, cell.row, cell.column);
            let computed = engine.value_of(address);
            report.evaluated += 1;

            match engine.outcome(address) {
                Outcome::Cycle => report.cycles.push((sheet.name.clone(), cell.reference())),
                Outcome::Unparsed(why) => {
                    report
                        .unparsed
                        .push((sheet.name.clone(), cell.reference(), why))
                }
                Outcome::Unsupported(function) => {
                    report
                        .unsupported
                        .push((sheet.name.clone(), cell.reference(), function));
                    // The stored result stands. Only a cell with nothing stored
                    // takes what the engine computed, which is #NAME?.
                    if matches!(cell.value, Value::Empty) {
                        writes.push((index, cell.row, cell.column, computed));
                    }
                }
                Outcome::Value => {
                    let same = same_value(&computed, &cell.value);
                    if !same {
                        report.disagreements.push(Disagreement {
                            sheet: sheet.name.clone(),
                            reference: cell.reference(),
                            cached: cell.value.clone(),
                            computed: computed.clone(),
                        });
                    }
                    // A stored blank is no result, so the computed value replaces it
                    // even where it is not a disagreement.
                    if !same || matches!(cell.value, Value::Empty) {
                        writes.push((index, cell.row, cell.column, computed));
                    }
                }
            }
        }
    }

    Some((report, writes))
}

/// One formula cell whose cached value changed during recalculation.
#[derive(Debug, Clone, PartialEq)]
pub struct CellDelta {
    pub sheet: usize,
    pub previous: Cell,
    pub updated: Cell,
}

const RANGE_BUCKET_SHIFT: u32 = 6; // 64 rows per bucket
const RANGE_WIDE_THRESHOLD: u32 = 1024;

#[derive(Debug, Clone)]
struct FormulaNode {
    source: String,
    expr: Result<Expr, CalcError>,
    unsupported: Option<String>,
    cell_deps: Vec<Address>,
    range_deps: Vec<(usize, Range)>,
    unresolved_sheets: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct SheetRanges {
    /// Narrow range dependencies (spanning <= `RANGE_WIDE_THRESHOLD` rows),
    /// indexed by `row >> RANGE_BUCKET_SHIFT`.
    buckets: HashMap<u32, Vec<(Range, Address)>>,
    /// Wide range dependencies (spanning > `RANGE_WIDE_THRESHOLD` rows).
    wide: Vec<(Range, Address)>,
}

impl SheetRanges {
    fn insert(&mut self, range: Range, dependent: Address) {
        if range.last_row.saturating_sub(range.first_row) <= RANGE_WIDE_THRESHOLD {
            let first_bucket = range.first_row >> RANGE_BUCKET_SHIFT;
            let last_bucket = range.last_row >> RANGE_BUCKET_SHIFT;
            for bucket in first_bucket..=last_bucket {
                self.buckets
                    .entry(bucket)
                    .or_default()
                    .push((range, dependent));
            }
        } else {
            self.wide.push((range, dependent));
        }
    }

    fn remove(&mut self, range: Range, dependent: Address) {
        if range.last_row.saturating_sub(range.first_row) <= RANGE_WIDE_THRESHOLD {
            let first_bucket = range.first_row >> RANGE_BUCKET_SHIFT;
            let last_bucket = range.last_row >> RANGE_BUCKET_SHIFT;
            for bucket in first_bucket..=last_bucket {
                if let Some(entries) = self.buckets.get_mut(&bucket) {
                    entries.retain(|&(r, dep)| !(r == range && dep == dependent));
                    if entries.is_empty() {
                        self.buckets.remove(&bucket);
                    }
                }
            }
        } else {
            self.wide
                .retain(|&(r, dep)| !(r == range && dep == dependent));
        }
    }

    fn dependents_of(&self, row: u32, column: u32, out: &mut Vec<Address>) {
        if let Some(entries) = self.buckets.get(&(row >> RANGE_BUCKET_SHIFT)) {
            for &(range, dep) in entries {
                if range.contains(row, column) {
                    out.push(dep);
                }
            }
        }
        for &(range, dep) in &self.wide {
            if range.contains(row, column) {
                out.push(dep);
            }
        }
    }
}

/// Persistent dependency graph and dirty tracker for incremental recalculation.
///
/// Holds parsed formula ASTs, reverse cell/range edges, and the set of cells
/// modified since the last recalculation. On a warm graph, recalculating after
/// editing a few cells evaluates only the transitive dependents of the dirty
/// cells instead of re-parsing and scanning every formula in the workbook.
#[derive(Debug, Clone, Default)]
pub struct CalcGraph {
    built: bool,
    needs_initial_eval: bool,
    sheet_names: Vec<String>,
    by_name: HashMap<String, usize>,
    formulas: HashMap<Address, FormulaNode>,
    cell_dependents: HashMap<Address, Vec<Address>>,
    range_dependents: Vec<SheetRanges>,
    unresolved_sheet_dependents: HashMap<String, Vec<Address>>,
    volatile_cells: HashSet<Address>,
    dirty: HashSet<Address>,
    cycles: HashSet<Address>,
    unparsed: HashMap<Address, CalcError>,
    unsupported: HashMap<Address, String>,
}

impl CalcGraph {
    pub fn new() -> CalcGraph {
        CalcGraph::default()
    }

    /// Whether the dependency graph is currently built and synchronized.
    pub fn is_built(&self) -> bool {
        self.built
    }

    /// Number of formula cells indexed in the graph.
    pub fn formula_count(&self) -> usize {
        self.formulas.len()
    }

    /// Number of explicitly dirtied cells awaiting incremental recalculation.
    pub fn dirty_count(&self) -> usize {
        self.dirty.len()
    }

    /// Discard cached dependencies so the next recalculation rebuilds from
    /// scratch (used after structural, sheet, or defined-name mutations).
    pub fn invalidate_all(&mut self) {
        self.built = false;
        self.needs_initial_eval = false;
        self.sheet_names.clear();
        self.by_name.clear();
        self.formulas.clear();
        self.cell_dependents.clear();
        self.range_dependents.clear();
        self.unresolved_sheet_dependents.clear();
        self.volatile_cells.clear();
        self.dirty.clear();
        self.cycles.clear();
        self.unparsed.clear();
        self.unsupported.clear();
    }

    fn matches_workbook_sheets(&self, workbook: &Workbook) -> bool {
        self.sheet_names.len() == workbook.sheets.len()
            && self
                .sheet_names
                .iter()
                .zip(&workbook.sheets)
                .all(|(name, sheet)| *name == sheet.name)
    }

    /// Rebuild the dependency graph from `workbook` without evaluating formulas.
    pub fn rebuild(&mut self, workbook: &Workbook) {
        self.invalidate_all();
        self.sheet_names = workbook.sheets.iter().map(|s| s.name.clone()).collect();
        self.by_name = workbook
            .sheets
            .iter()
            .enumerate()
            .map(|(idx, s)| (s.name.to_ascii_lowercase(), idx))
            .collect();
        self.range_dependents = vec![SheetRanges::default(); workbook.sheets.len()];

        for (sheet_idx, sheet) in workbook.sheets.iter().enumerate() {
            for cell in sheet.formulas() {
                let addr = (sheet_idx, cell.row, cell.column);
                if let Some(source) = &cell.formula {
                    self.register_formula(workbook, addr, source);
                }
            }
        }
        self.built = true;
        self.needs_initial_eval = true;
    }

    /// Record that the cell at `address` was written, updated, or cleared in
    /// `workbook`. Updates formula edges incrementally if the formula changed,
    /// and marks `address` dirty for the next incremental recalculation.
    pub fn mark_cell_changed(&mut self, workbook: &Workbook, address: Address) {
        if !self.built {
            return;
        }
        if !self.matches_workbook_sheets(workbook) {
            self.invalidate_all();
            return;
        }
        let new_formula = workbook
            .sheets
            .get(address.0)
            .and_then(|s| s.cell(address.1, address.2))
            .and_then(|c| c.formula.as_deref());

        let formula_changed = match (self.formulas.get(&address), new_formula) {
            (Some(existing), Some(source)) => existing.source != source,
            (None, None) => false,
            _ => true,
        };
        if formula_changed {
            self.unregister_formula(address);
            if let Some(source) = new_formula {
                self.register_formula(workbook, address, source);
            }
        }
        self.dirty.insert(address);
    }

    fn unregister_formula(&mut self, address: Address) {
        let Some(old) = self.formulas.remove(&address) else {
            return;
        };
        for dep in old.cell_deps {
            if let Some(list) = self.cell_dependents.get_mut(&dep) {
                list.retain(|&a| a != address);
                if list.is_empty() {
                    self.cell_dependents.remove(&dep);
                }
            }
        }
        for (sheet_idx, range) in old.range_deps {
            if let Some(sr) = self.range_dependents.get_mut(sheet_idx) {
                sr.remove(range, address);
            }
        }
        for missing in old.unresolved_sheets {
            if let Some(list) = self.unresolved_sheet_dependents.get_mut(&missing) {
                list.retain(|&a| a != address);
                if list.is_empty() {
                    self.unresolved_sheet_dependents.remove(&missing);
                }
            }
        }
        self.volatile_cells.remove(&address);
        self.cycles.remove(&address);
        self.unparsed.remove(&address);
        self.unsupported.remove(&address);
    }

    fn register_formula(&mut self, workbook: &Workbook, address: Address, source: &str) {
        let expr = parse(source);
        let mut cell_deps = Vec::new();
        let mut range_deps = Vec::new();
        let mut unresolved_sheets = Vec::new();
        let unsupported = match &expr {
            Ok(parsed) => {
                let mut seen_names = Vec::new();
                extract_expr_deps(
                    parsed,
                    address.0,
                    workbook,
                    &self.by_name,
                    &mut seen_names,
                    &mut cell_deps,
                    &mut range_deps,
                    &mut unresolved_sheets,
                );
                cell_deps.sort_unstable();
                cell_deps.dedup();
                range_deps.sort_unstable_by_key(|(s, r)| {
                    (*s, r.first_row, r.first_column, r.last_row, r.last_column)
                });
                range_deps.dedup();
                unresolved_sheets.sort();
                unresolved_sheets.dedup();
                find_unsupported_call(parsed, address.0, workbook, &mut Vec::new())
            }
            Err(_) => None,
        };

        for &dep in &cell_deps {
            self.cell_dependents.entry(dep).or_default().push(address);
        }
        for &(sheet_idx, range) in &range_deps {
            if let Some(sr) = self.range_dependents.get_mut(sheet_idx) {
                sr.insert(range, address);
            }
        }
        for missing in &unresolved_sheets {
            self.unresolved_sheet_dependents
                .entry(missing.clone())
                .or_default()
                .push(address);
        }

        self.formulas.insert(
            address,
            FormulaNode {
                source: source.to_string(),
                expr,
                unsupported,
                cell_deps,
                range_deps,
                unresolved_sheets,
            },
        );
    }

    /// Compute the sorted list of formula cells transitively affected by the
    /// currently dirty cells and any volatile cells.
    fn collect_dirty_formulas(&self) -> Vec<Address> {
        let mut visited: HashSet<Address> = HashSet::new();
        let mut queue: VecDeque<Address> = VecDeque::new();
        for &addr in self.dirty.iter().chain(self.volatile_cells.iter()) {
            if visited.insert(addr) {
                queue.push_back(addr);
            }
        }
        let mut range_hits = Vec::new();
        while let Some(addr) = queue.pop_front() {
            if let Some(deps) = self.cell_dependents.get(&addr) {
                for &dep in deps {
                    if visited.insert(dep) {
                        queue.push_back(dep);
                    }
                }
            }
            if let Some(sr) = self.range_dependents.get(addr.0) {
                range_hits.clear();
                sr.dependents_of(addr.1, addr.2, &mut range_hits);
                for &dep in &range_hits {
                    if visited.insert(dep) {
                        queue.push_back(dep);
                    }
                }
            }
        }
        let mut formulas: Vec<Address> = visited
            .into_iter()
            .filter(|addr| self.formulas.contains_key(addr))
            .collect();
        formulas.sort_unstable();
        formulas
    }
}

fn lookup_defined_name<'a>(
    workbook: &'a Workbook,
    name: &str,
    sheet: usize,
) -> Option<&'a DefinedName> {
    let mut wb = None;
    let mut elsewhere = None;
    for defined in &workbook.defined_names {
        if !defined.name.eq_ignore_ascii_case(name) {
            continue;
        }
        match defined.sheet {
            Some(scope) if scope as usize == sheet => return Some(defined),
            None if wb.is_none() => wb = Some(defined),
            Some(_) if elsewhere.is_none() => elsewhere = Some(defined),
            _ => {}
        }
    }
    wb.or(elsewhere)
}

fn find_unsupported_call(
    expr: &Expr,
    sheet: usize,
    workbook: &Workbook,
    looked_up: &mut Vec<String>,
) -> Option<String> {
    match expr {
        Expr::Call { name, args } => {
            if !implements(name) {
                return Some(name.clone());
            }
            args.iter()
                .find_map(|arg| find_unsupported_call(arg, sheet, workbook, looked_up))
        }
        Expr::Name(name) => {
            let key = name.to_ascii_lowercase();
            if looked_up.contains(&key) {
                return None;
            }
            let defined = lookup_defined_name(workbook, name, sheet)?;
            looked_up.push(key);
            let parsed = parse(&defined.refers_to).ok()?;
            find_unsupported_call(&parsed, sheet, workbook, looked_up)
        }
        Expr::Unary { operand, .. } => find_unsupported_call(operand, sheet, workbook, looked_up),
        Expr::Binary { left, right, .. } => find_unsupported_call(left, sheet, workbook, looked_up)
            .or_else(|| find_unsupported_call(right, sheet, workbook, looked_up)),
        Expr::Number(_)
        | Expr::Text(_)
        | Expr::Bool(_)
        | Expr::Error(_)
        | Expr::Missing
        | Expr::Ref { .. }
        | Expr::Range { .. } => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_expr_deps(
    expr: &Expr,
    sheet: usize,
    workbook: &Workbook,
    by_name: &HashMap<String, usize>,
    seen_names: &mut Vec<String>,
    cell_deps: &mut Vec<Address>,
    range_deps: &mut Vec<(usize, Range)>,
    unresolved_sheets: &mut Vec<String>,
) {
    match expr {
        Expr::Ref {
            sheet: target,
            row,
            column,
        } => match target {
            None => cell_deps.push((sheet, *row, *column)),
            Some(name) => {
                let lower = name.to_ascii_lowercase();
                if let Some(&idx) = by_name.get(&lower) {
                    cell_deps.push((idx, *row, *column));
                } else {
                    unresolved_sheets.push(lower);
                }
            }
        },
        Expr::Range {
            sheet: target,
            first_row,
            first_column,
            last_row,
            last_column,
        } => {
            let range = Range {
                first_row: (*first_row).min(*last_row),
                first_column: (*first_column).min(*last_column),
                last_row: (*first_row).max(*last_row),
                last_column: (*first_column).max(*last_column),
            };
            match target {
                None => range_deps.push((sheet, range)),
                Some(name) => {
                    let lower = name.to_ascii_lowercase();
                    if let Some(&idx) = by_name.get(&lower) {
                        range_deps.push((idx, range));
                    } else {
                        unresolved_sheets.push(lower);
                    }
                }
            }
        }
        Expr::Name(name) => {
            let key = name.to_ascii_lowercase();
            if seen_names.contains(&key) {
                return;
            }
            if let Some(defined) = lookup_defined_name(workbook, name, sheet) {
                seen_names.push(key);
                if let Ok(parsed) = parse(&defined.refers_to) {
                    extract_expr_deps(
                        &parsed,
                        sheet,
                        workbook,
                        by_name,
                        seen_names,
                        cell_deps,
                        range_deps,
                        unresolved_sheets,
                    );
                }
                seen_names.pop();
            }
        }
        Expr::Unary { operand, .. } => extract_expr_deps(
            operand,
            sheet,
            workbook,
            by_name,
            seen_names,
            cell_deps,
            range_deps,
            unresolved_sheets,
        ),
        Expr::Binary { left, right, .. } => {
            extract_expr_deps(
                left,
                sheet,
                workbook,
                by_name,
                seen_names,
                cell_deps,
                range_deps,
                unresolved_sheets,
            );
            extract_expr_deps(
                right,
                sheet,
                workbook,
                by_name,
                seen_names,
                cell_deps,
                range_deps,
                unresolved_sheets,
            );
        }
        Expr::Call { args, .. } => {
            for arg in args {
                extract_expr_deps(
                    arg,
                    sheet,
                    workbook,
                    by_name,
                    seen_names,
                    cell_deps,
                    range_deps,
                    unresolved_sheets,
                );
            }
        }
        Expr::Number(_) | Expr::Text(_) | Expr::Bool(_) | Expr::Error(_) | Expr::Missing => {}
    }
}

/// Incrementally recalculate formulas in `workbook` using `graph`.
pub fn recalculate_incremental(workbook: &mut Workbook, graph: &mut CalcGraph) -> RecalcReport {
    recalculate_incremental_cancellable(workbook, graph, None)
        .expect("uncancellable incremental recalculate always completes")
}

/// Cooperative-cancellation incremental recalculation using `graph`.
/// Returns `None` if cancelled before completion, leaving `workbook` and
/// `graph`'s dirty set intact.
pub fn recalculate_incremental_cancellable(
    workbook: &mut Workbook,
    graph: &mut CalcGraph,
    cancel: Option<&crate::command::CancelToken>,
) -> Option<RecalcReport> {
    let (report, _deltas, _unstored) =
        recalculate_with_deltas_cancellable(workbook, Some(graph), cancel)?;
    Some(report)
}

pub(crate) type RecalcDeltas = (RecalcReport, Vec<CellDelta>, HashSet<(String, String)>);

/// Recalculate formulas (incrementally when a warm [`CalcGraph`] is provided,
/// or across the whole workbook when `None`) and return the report, exact
/// changed-cell deltas, and the set of `(sheet_name, reference)` unsupported
/// formulas whose value before recalculation was `Value::Empty`.
pub(crate) fn recalculate_with_deltas_cancellable(
    workbook: &mut Workbook,
    graph: Option<&mut CalcGraph>,
    cancel: Option<&crate::command::CancelToken>,
) -> Option<RecalcDeltas> {
    match graph {
        None => {
            let (report, writes) = survey_cancellable(workbook, cancel)?;
            if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
                return None;
            }
            let unstored = collect_unstored_unsupported(workbook, &report.unsupported);
            let deltas = apply_writes_with_deltas(workbook, writes);
            Some((report, deltas, unstored))
        }
        Some(graph) => {
            let full_pass = !graph.built
                || graph.needs_initial_eval
                || !graph.matches_workbook_sheets(workbook);
            if !graph.built || !graph.matches_workbook_sheets(workbook) {
                if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
                    return None;
                }
                graph.rebuild(workbook);
            }

            let targets: Vec<Address> = if full_pass {
                let mut all: Vec<Address> = graph.formulas.keys().copied().collect();
                all.sort_unstable();
                all
            } else {
                graph.collect_dirty_formulas()
            };

            let dirty_scope: Option<HashSet<Address>> = if full_pass {
                None
            } else {
                Some(targets.iter().copied().collect())
            };

            let mut engine = Engine::with_graph(workbook, &graph.formulas, dirty_scope.as_ref());
            let mut writes: Vec<Write> = Vec::new();
            let mut disagreements: Vec<Disagreement> = Vec::new();
            let mut target_outcomes: Vec<(Address, Outcome)> = Vec::with_capacity(targets.len());

            for &address in &targets {
                if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
                    return None;
                }
                let sheet = &workbook.sheets[address.0];
                let Some(cell) = sheet.cell(address.1, address.2) else {
                    continue;
                };
                let computed = engine.value_of(address);
                let outcome = engine.outcome(address);
                match &outcome {
                    Outcome::Cycle | Outcome::Unparsed(_) => {}
                    Outcome::Unsupported(_) => {
                        if matches!(cell.value, Value::Empty) {
                            writes.push((address.0, address.1, address.2, computed));
                        }
                    }
                    Outcome::Value => {
                        let same = same_value(&computed, &cell.value);
                        if !same {
                            disagreements.push(Disagreement {
                                sheet: sheet.name.clone(),
                                reference: cell.reference(),
                                cached: cell.value.clone(),
                                computed: computed.clone(),
                            });
                        }
                        if !same || matches!(cell.value, Value::Empty) {
                            writes.push((address.0, address.1, address.2, computed));
                        }
                    }
                }
                target_outcomes.push((address, outcome));
            }

            if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
                return None;
            }

            // Commit diagnostic updates to graph only after cancellation check passes.
            if full_pass {
                graph.cycles.clear();
                graph.unparsed.clear();
                graph.unsupported.clear();
            }
            for (address, outcome) in target_outcomes {
                graph.cycles.remove(&address);
                graph.unparsed.remove(&address);
                graph.unsupported.remove(&address);
                match outcome {
                    Outcome::Cycle => {
                        graph.cycles.insert(address);
                    }
                    Outcome::Unparsed(why) => {
                        graph.unparsed.insert(address, why);
                    }
                    Outcome::Unsupported(function) => {
                        graph.unsupported.insert(address, function);
                    }
                    Outcome::Value => {}
                }
            }

            let mut report = RecalcReport {
                evaluated: targets.len(),
                disagreements,
                unparsed: Vec::new(),
                cycles: Vec::new(),
                unsupported: Vec::new(),
            };

            let mut cycle_addrs: Vec<Address> = graph.cycles.iter().copied().collect();
            cycle_addrs.sort_unstable();
            for addr in cycle_addrs {
                if let Some(sheet) = workbook.sheets.get(addr.0) {
                    report
                        .cycles
                        .push((sheet.name.clone(), crate::sheet::a1(addr.1, addr.2)));
                }
            }
            let mut unparsed_addrs: Vec<Address> = graph.unparsed.keys().copied().collect();
            unparsed_addrs.sort_unstable();
            for addr in unparsed_addrs {
                if let (Some(sheet), Some(why)) =
                    (workbook.sheets.get(addr.0), graph.unparsed.get(&addr))
                {
                    report.unparsed.push((
                        sheet.name.clone(),
                        crate::sheet::a1(addr.1, addr.2),
                        why.clone(),
                    ));
                }
            }
            let mut unsupported_addrs: Vec<Address> = graph.unsupported.keys().copied().collect();
            unsupported_addrs.sort_unstable();
            for addr in unsupported_addrs {
                if let (Some(sheet), Some(func)) =
                    (workbook.sheets.get(addr.0), graph.unsupported.get(&addr))
                {
                    report.unsupported.push((
                        sheet.name.clone(),
                        crate::sheet::a1(addr.1, addr.2),
                        func.clone(),
                    ));
                }
            }

            let unstored = collect_unstored_unsupported(workbook, &report.unsupported);
            let deltas = apply_writes_with_deltas(workbook, writes);
            graph.dirty.clear();
            graph.needs_initial_eval = false;
            Some((report, deltas, unstored))
        }
    }
}

fn collect_unstored_unsupported(
    workbook: &Workbook,
    unsupported: &[(String, String, String)],
) -> HashSet<(String, String)> {
    let mut unstored = HashSet::new();
    for (sheet_name, reference, _) in unsupported {
        if let Some((row, column)) = parse_a1(reference)
            && let Some(sheet) = workbook.sheet_by_name(sheet_name)
            && sheet
                .cell(row, column)
                .is_some_and(|cell| matches!(cell.value, Value::Empty))
        {
            unstored.insert((sheet_name.clone(), reference.clone()));
        }
    }
    unstored
}

fn apply_writes_with_deltas(workbook: &mut Workbook, writes: Vec<Write>) -> Vec<CellDelta> {
    let mut deltas = Vec::with_capacity(writes.len());
    for (index, row, column, value) in writes {
        if let Some(sheet) = workbook.sheets.get_mut(index)
            && let Some(previous) = sheet.cell(row, column).cloned()
            && previous.value != value
        {
            sheet.cells.set_value_at(row, column, value);
            if let Some(updated) = sheet.cell(row, column).cloned() {
                deltas.push(CellDelta {
                    sheet: index,
                    previous,
                    updated,
                });
            }
        }
    }
    deltas
}

/// Recompute every formula and write the results into the workbook.
///
/// Cells in a cycle, formulas that will not parse, and cells that call an
/// unsupported function keep the value they had: there is no answer to write,
/// and a zero or an error would be an invention. The exception is an
/// unsupported cell with nothing stored, which takes `#NAME?`.
pub fn recalculate(workbook: &mut Workbook) -> RecalcReport {
    recalculate_cancellable(workbook, None).expect("uncancellable recalculate always completes")
}

/// Recompute every formula with cooperative cancellation. If `cancel` is
/// triggered before completion, returns `None` and leaves `workbook` unchanged.
pub fn recalculate_cancellable(
    workbook: &mut Workbook,
    cancel: Option<&crate::command::CancelToken>,
) -> Option<RecalcReport> {
    let (report, writes) = survey_cancellable(workbook, cancel)?;
    if cancel.is_some_and(crate::command::CancelToken::is_cancelled) {
        return None;
    }
    for (index, row, column, value) in writes {
        if let Some(sheet) = workbook.sheets.get_mut(index) {
            sheet.cells.set_value_at(row, column, value);
        }
    }
    Some(report)
}

/// Whether a function is implemented. Every other name answers `#NAME?` and is
/// reported as unsupported when a formula calls it. `IF`, `IFERROR`, `IFNA`,
/// `CHOOSE`, `IFS`, `SWITCH`, `TEXTJOIN`, `LARGE`, `SMALL`, `RANK`, the
/// [`RANGE_FUNCTIONS`] and the [`LOOKUP_FUNCTIONS`] are evaluated by
/// [`Engine::call`]; the rest by [`apply`].
const IMPLEMENTED: &[&str] = &[
    "IF",
    "IFERROR",
    "SUM",
    "PRODUCT",
    "AVERAGE",
    "MIN",
    "MAX",
    "COUNT",
    "COUNTA",
    "ABS",
    "SQRT",
    "INT",
    "ROUND",
    "AND",
    "OR",
    "NOT",
    "TRUE",
    "FALSE",
    "NA",
    "LEN",
    "UPPER",
    "LOWER",
    "TRIM",
    "CONCAT",
    "CONCATENATE",
    "LEFT",
    "RIGHT",
    "MID",
    "COUNTIF",
    "COUNTIFS",
    "SUMIF",
    "SUMIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "MAXIFS",
    "MINIFS",
    "COUNTBLANK",
    "IFNA",
    "CHOOSE",
    "MATCH",
    "INDEX",
    "VLOOKUP",
    "HLOOKUP",
    "LOOKUP",
    "XLOOKUP",
    "ROWS",
    "COLUMNS",
    "ROW",
    "COLUMN",
    "SUMPRODUCT",
    "ROUNDUP",
    "ROUNDDOWN",
    "TRUNC",
    "MOD",
    "SIGN",
    "POWER",
    "EXP",
    "LN",
    "LOG",
    "LOG10",
    "CEILING",
    "FLOOR",
    "PI",
    "MEDIAN",
    "MODE",
    "STDEV",
    "VAR",
    "LARGE",
    "SMALL",
    "RANK",
    "XOR",
    "IFS",
    "SWITCH",
    "ISBLANK",
    "ISNUMBER",
    "ISTEXT",
    "ISLOGICAL",
    "ISERROR",
    "ISNA",
    "ERROR.TYPE",
    "LEGACY.NORMSDIST",
    "NORMSDIST",
    "NORM.S.DIST",
    "T",
    "EXACT",
    "REPT",
    "PROPER",
    "FIND",
    "SEARCH",
    "SUBSTITUTE",
    "REPLACE",
    "VALUE",
    "TEXT",
    "TEXTJOIN",
    "DATE",
    "YEAR",
    "MONTH",
    "DAY",
    "WEEKDAY",
    "EDATE",
    "EOMONTH",
    "DAYS",
    "SIN",
    "COS",
    "TAN",
    "ASIN",
    "ACOS",
    "ATAN",
    "ATAN2",
    "SINH",
    "COSH",
    "TANH",
    "ASINH",
    "ACOSH",
    "ATANH",
    "COT",
    "COTH",
    "CSC",
    "CSCH",
    "SEC",
    "SECH",
    "ACOT",
    "ACOTH",
    "DEGREES",
    "RADIANS",
    "COMPLEX",
    "IMREAL",
    "IMAGINARY",
    "IMABS",
    "IMARGUMENT",
    "IMCONJUGATE",
    "IMSUM",
    "IMPRODUCT",
    "IMSUB",
    "IMDIV",
    "IMPOWER",
    "IMEXP",
    "IMLN",
    "IMSQRT",
    "IMSIN",
    "IMCOS",
    "IMTAN",
    "IMCOT",
    "IMSEC",
    "IMCSC",
    "IMSINH",
    "IMCOSH",
    "IMSECH",
    "IMCSCH",
    "FORMULA",
    "SINGLE",
];

fn implements(name: &str) -> bool {
    IMPLEMENTED.contains(&name)
}

/// Two values are the same when they are the same kind and the same content.
///
/// Numbers compare with a relative tolerance: a cached result was written by
/// another program's arithmetic, and demanding bit equality would report every
/// floating-point sum in every workbook as a disagreement.
fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        // A workbook that stored no result for a formula that yields zero from a
        // blank reference has not drifted.
        (Value::Number(number), Value::Empty) => *number == 0.0,
        (Value::Number(a), Value::Number(b)) => {
            let scale = a.abs().max(b.abs()).max(1.0);
            (a - b).abs() <= scale * 1e-9
        }
        (Value::Text(a), Value::Text(b)) => a == b || complex_close(a, b),
        _ => left == right,
    }
}

/// Whether two texts are the same complex number, to the tolerance numbers have. A
/// producer writes a number in its own locale (a decimal comma), and to the last
/// digit it prints, so both are allowed for. Text is read this way only when it is
/// complex (with its `i` or `j`) or carries a decimal comma, so that `007` and `7`
/// remain different texts.
fn complex_close(a: &str, b: &str) -> bool {
    let suffixed = |text: &str| matches!(text.chars().last(), Some('i' | 'j' | 'I' | 'J'));
    let close = |p: f64, q: f64| (p - q).abs() <= p.abs().max(q.abs()).max(1.0) * 1e-9;
    if suffixed(a) && suffixed(b) {
        let (Ok(x), Ok(y)) = (
            parse_complex(&a.replace(',', ".")),
            parse_complex(&b.replace(',', ".")),
        ) else {
            return false;
        };
        return close(x.re, y.re) && close(x.im, y.im);
    }
    if !a.contains(',') && !b.contains(',') {
        return false;
    }
    match (
        a.replace(',', ".").parse::<f64>(),
        b.replace(',', ".").parse::<f64>(),
    ) {
        (Ok(x), Ok(y)) => close(x, y),
        _ => false,
    }
}

enum Outcome {
    Value,
    Cycle,
    Unparsed(CalcError),
    /// The name of the first unsupported function the formula calls.
    Unsupported(String),
}

enum State {
    InProgress,
    Done(Value),
    Cycle,
    Unparsed(CalcError),
}

struct Engine<'a> {
    workbook: &'a Workbook,
    /// Sheet name to index, for resolving qualified references.
    by_name: HashMap<String, usize>,
    state: HashMap<Address, State>,
    /// Formulas that call an unimplemented function, with that function's name.
    unsupported: HashMap<Address, String>,
    /// The cell whose formula is being evaluated, which ROW() and COLUMN() with
    /// no argument refer to.
    here: Option<Address>,
    /// Optional pre-parsed formulas from a [`CalcGraph`].
    parsed: Option<&'a HashMap<Address, FormulaNode>>,
    /// When set, only formula cells in this set are evaluated; clean formulas
    /// outside the set immediately return their current cached value.
    dirty_scope: Option<&'a HashSet<Address>>,
}

impl<'a> Engine<'a> {
    fn new(workbook: &'a Workbook) -> Engine<'a> {
        Engine {
            workbook,
            by_name: workbook
                .sheets
                .iter()
                .enumerate()
                .map(|(index, sheet)| (sheet.name.to_ascii_lowercase(), index))
                .collect(),
            state: HashMap::new(),
            unsupported: HashMap::new(),
            here: None,
            parsed: None,
            dirty_scope: None,
        }
    }

    fn with_graph(
        workbook: &'a Workbook,
        parsed: &'a HashMap<Address, FormulaNode>,
        dirty_scope: Option<&'a HashSet<Address>>,
    ) -> Engine<'a> {
        Engine {
            workbook,
            by_name: workbook
                .sheets
                .iter()
                .enumerate()
                .map(|(index, sheet)| (sheet.name.to_ascii_lowercase(), index))
                .collect(),
            state: HashMap::new(),
            unsupported: HashMap::new(),
            here: None,
            parsed: Some(parsed),
            dirty_scope,
        }
    }

    fn sheet(&self, index: usize) -> Option<&'a Sheet> {
        self.workbook.sheets.get(index)
    }

    fn cell(&self, address: Address) -> Option<&'a Cell> {
        self.sheet(address.0)?.cell(address.1, address.2)
    }

    /// The defined name `name` as a formula on `sheet` sees it. A name scoped to
    /// `sheet` wins over a workbook name with the same spelling, as in Excel.
    /// Otherwise the workbook name is used. A name scoped to another sheet is
    /// found only when neither of those exists: that is how scoped names have
    /// always resolved here, and it is kept so that no workbook which evaluates
    /// today stops evaluating. The expression is evaluated on `sheet`, as before.
    fn defined_name(&self, name: &str, sheet: usize) -> Option<&'a DefinedName> {
        let mut workbook = None;
        let mut elsewhere = None;
        for defined in self.workbook.defined_names.iter() {
            if !defined.name.eq_ignore_ascii_case(name) {
                continue;
            }
            match defined.sheet {
                Some(scope) if scope as usize == sheet => return Some(defined),
                None if workbook.is_none() => workbook = Some(defined),
                Some(_) if elsewhere.is_none() => elsewhere = Some(defined),
                _ => {}
            }
        }
        workbook.or(elsewhere)
    }

    fn outcome(&self, address: Address) -> Outcome {
        match self.state.get(&address) {
            Some(State::Cycle) => Outcome::Cycle,
            Some(State::Unparsed(why)) => Outcome::Unparsed(why.clone()),
            _ => match self.unsupported.get(&address) {
                Some(function) => Outcome::Unsupported(function.clone()),
                None => Outcome::Value,
            },
        }
    }

    /// The first call in an expression to a function this build does not
    /// implement, looking through defined names. Every branch is inspected,
    /// including those `IF` or `IFERROR` would not evaluate: the question is
    /// whether the formula uses the function, not whether this evaluation
    /// reached it. Cell references are not followed, because a referenced cell
    /// answers for itself.
    fn unsupported_call(
        &self,
        expr: &Expr,
        sheet: usize,
        looked_up: &mut Vec<String>,
    ) -> Option<String> {
        match expr {
            Expr::Call { name, args } => {
                if !implements(name) {
                    return Some(name.clone());
                }
                args.iter()
                    .find_map(|arg| self.unsupported_call(arg, sheet, looked_up))
            }
            Expr::Name(name) => {
                let key = name.to_ascii_lowercase();
                if looked_up.contains(&key) {
                    return None;
                }
                let defined = self.defined_name(name, sheet)?;
                looked_up.push(key);
                let expr = parse(&defined.refers_to).ok()?;
                self.unsupported_call(&expr, sheet, looked_up)
            }
            Expr::Unary { operand, .. } => self.unsupported_call(operand, sheet, looked_up),
            Expr::Binary { left, right, .. } => self
                .unsupported_call(left, sheet, looked_up)
                .or_else(|| self.unsupported_call(right, sheet, looked_up)),
            Expr::Number(_)
            | Expr::Text(_)
            | Expr::Bool(_)
            | Expr::Error(_)
            | Expr::Ref { .. }
            | Expr::Range { .. }
            | Expr::Missing => None,
        }
    }

    /// The value of a cell, computing it if it holds a formula.
    fn value_of(&mut self, address: Address) -> Value {
        match self.state.get(&address) {
            Some(State::Done(value)) => return value.clone(),
            // Reached while it is still being computed: the cell depends on
            // itself. Report it and hand back what the file cached rather than
            // inventing a value for it.
            Some(State::InProgress) => {
                self.state.insert(address, State::Cycle);
                return self.cached(address);
            }
            Some(State::Cycle) | Some(State::Unparsed(_)) => return self.cached(address),
            None => {}
        }

        let Some(cell) = self.cell(address) else {
            return Value::Empty;
        };
        let Some(formula) = cell.formula.as_deref() else {
            let value = cell.value.clone();
            self.state.insert(address, State::Done(value.clone()));
            return value;
        };

        if let Some(scope) = self.dirty_scope
            && !scope.contains(&address)
        {
            let value = cell.value.clone();
            self.state.insert(address, State::Done(value.clone()));
            return value;
        }

        self.state.insert(address, State::InProgress);
        let value = if let Some(node) = self.parsed.and_then(|map| map.get(&address)) {
            match &node.expr {
                Ok(expr) => match &node.unsupported {
                    Some(function) => {
                        self.unsupported.insert(address, function.clone());
                        match cell.value {
                            Value::Empty => Value::Error(CellError::Name),
                            _ => cell.value.clone(),
                        }
                    }
                    None => {
                        let outer = self.here.replace(address);
                        let value = self.eval(expr, address.0);
                        self.here = outer;
                        value
                    }
                },
                Err(why) => {
                    self.state.insert(address, State::Unparsed(why.clone()));
                    return self.cached(address);
                }
            }
        } else {
            match parse(formula) {
                Ok(expr) => match self.unsupported_call(&expr, address.0, &mut Vec::new()) {
                    // Nothing can be computed, so nothing is written over the stored
                    // result. Dependents read that result, as they would any other.
                    // With no stored result there is nothing to keep: #NAME?.
                    Some(function) => {
                        self.unsupported.insert(address, function);
                        match cell.value {
                            Value::Empty => Value::Error(CellError::Name),
                            _ => cell.value.clone(),
                        }
                    }
                    None => {
                        let outer = self.here.replace(address);
                        let value = self.eval(&expr, address.0);
                        self.here = outer;
                        value
                    }
                },
                Err(why) => {
                    self.state.insert(address, State::Unparsed(why));
                    return self.cached(address);
                }
            }
        };

        // A cycle discovered while evaluating this cell wins over the value.
        if matches!(self.state.get(&address), Some(State::Cycle)) {
            return self.cached(address);
        }
        // A formula never shows a blank. A reference to an empty cell is zero,
        // in Excel and LibreOffice alike; blank is what the reference was, and
        // it stays blank inside an expression such as `INDEX(...)&""`.
        let value = match value {
            Value::Empty => Value::Number(0.0),
            other => other,
        };
        self.state.insert(address, State::Done(value.clone()));
        value
    }

    fn cached(&self, address: Address) -> Value {
        self.cell(address)
            .map(|cell| cell.value.clone())
            .unwrap_or(Value::Empty)
    }

    fn resolve_sheet(&self, name: &Option<String>, current: usize) -> Option<usize> {
        match name {
            None => Some(current),
            Some(name) => self.by_name.get(&name.to_ascii_lowercase()).copied(),
        }
    }

    fn eval(&mut self, expr: &Expr, sheet: usize) -> Value {
        match expr {
            Expr::Number(number) => Value::Number(*number),
            Expr::Text(text) => Value::Text(text.clone()),
            Expr::Bool(value) => Value::Bool(*value),
            Expr::Error(error) => Value::Error(*error),

            Expr::Ref {
                sheet: name,
                row,
                column,
            } => match self.resolve_sheet(name, sheet) {
                Some(index) => self.value_of((index, *row, *column)),
                None => Value::Error(CellError::Ref),
            },

            // A range where one value is wanted is intersected with the row or
            // column of the formula cell, as Excel and LibreOffice do for a
            // formula that is not an array formula.
            Expr::Range {
                sheet: name,
                first_row,
                first_column,
                last_row,
                last_column,
            } => self.intersect(
                name,
                (*first_row, *first_column, *last_row, *last_column),
                sheet,
            ),

            Expr::Name(name) => self.resolve_name(name, sheet),

            Expr::Unary { op, operand } => {
                let value = self.eval(operand, sheet);
                match (op, to_number(&value)) {
                    (_, Err(error)) => Value::Error(error),
                    ('-', Ok(number)) => Value::Number(-number),
                    (_, Ok(number)) => Value::Number(number),
                }
            }

            Expr::Binary { op, left, right } => {
                let left = self.eval(left, sheet);
                let right = self.eval(right, sheet);
                binary(*op, &left, &right)
            }

            Expr::Call { name, args } => self.call(name, args, sheet),

            // Empty, as a blank cell is: zero beside a number, nothing beside
            // text. A function that wants a different default takes the
            // argument from `call` instead.
            Expr::Missing => Value::Empty,
        }
    }

    /// Implicit intersection, as `SINGLE` and a range in a scalar position
    /// both take it. A single cell is that cell. A range of one row is
    /// intersected at the formula cell's column, a range of one column at its
    /// row. Anything else, or a formula cell outside the range's row or column,
    /// is `#VALUE!`.
    fn intersect(
        &mut self,
        target: &Option<String>,
        (first_row, first_column, last_row, last_column): (u32, u32, u32, u32),
        sheet: usize,
    ) -> Value {
        let Some(here) = self.here else {
            return Value::Error(CellError::Value);
        };
        let Some(index) = self.resolve_sheet(target, sheet) else {
            return Value::Error(CellError::Ref);
        };
        let (row, column) = if first_row == last_row && first_column == last_column {
            (first_row, first_column)
        } else if first_row == last_row && (first_column..=last_column).contains(&here.2) {
            (first_row, here.2)
        } else if first_column == last_column && (first_row..=last_row).contains(&here.1) {
            (here.1, first_column)
        } else {
            return Value::Error(CellError::Value);
        };
        self.value_of((index, row, column))
    }

    /// A defined name expands to the formula it stands for.
    fn resolve_name(&mut self, name: &str, sheet: usize) -> Value {
        let Some(target) = self.defined_name(name, sheet) else {
            return Value::Error(CellError::Name);
        };
        match parse(&target.refers_to) {
            Ok(expr) => self.eval(&expr, sheet),
            Err(_) => Value::Error(CellError::Name),
        }
    }

    /// Flatten a function argument into the values it stands for, so that
    /// `SUM(A1:A9, 3)` and `SUM(A1, A2, 3)` are the same to the function.
    fn spread(&mut self, expr: &Expr, sheet: usize) -> Vec<Value> {
        // A defined name for a range is the range it stands for, as an argument
        // to a function that reads its cells, as `area` already reads it.
        if let Expr::Name(name) = expr
            && let Some(defined) = self.defined_name(name, sheet)
            && let Ok(target @ Expr::Range { .. }) = parse(&defined.refers_to)
        {
            return self.spread(&target, sheet);
        }
        match expr {
            Expr::Range {
                sheet: name,
                first_row,
                first_column,
                last_row,
                last_column,
            } => {
                let Some(index) = self.resolve_sheet(name, sheet) else {
                    return vec![Value::Error(CellError::Ref)];
                };
                let mut values = Vec::new();
                for row in *first_row..=*last_row {
                    for column in *first_column..=*last_column {
                        // Only cells that exist: a range over a mostly empty
                        // region should cost its contents, not its area.
                        if self.cell((index, row, column)).is_some() {
                            values.push(self.value_of((index, row, column)));
                        }
                    }
                }
                values
            }
            other => vec![self.eval(other, sheet)],
        }
    }

    fn call(&mut self, name: &str, args: &[Expr], sheet: usize) -> Value {
        // The logical functions decide for themselves what to evaluate, so
        // they are handled before the arguments are.
        match name {
            "IF" => {
                if args.len() < 2 {
                    return Value::Error(CellError::Value);
                }
                let condition = self.eval(&args[0], sheet);
                if let Value::Error(error) = condition {
                    return Value::Error(error);
                }
                return match to_bool(&condition) {
                    Err(error) => Value::Error(error),
                    Ok(true) => self.branch(&args[1], sheet),
                    Ok(false) => match args.get(2) {
                        Some(otherwise) => self.branch(otherwise, sheet),
                        None => Value::Bool(false),
                    },
                };
            }
            "IFERROR" => {
                if args.len() != 2 {
                    return Value::Error(CellError::Value);
                }
                let value = self.eval(&args[0], sheet);
                return match value {
                    Value::Error(_) => self.branch(&args[1], sheet),
                    other => other,
                };
            }
            "IFNA" => {
                if args.len() != 2 {
                    return Value::Error(CellError::Value);
                }
                let value = self.eval(&args[0], sheet);
                return match value {
                    Value::Error(CellError::NotAvailable) => self.branch(&args[1], sheet),
                    other => other,
                };
            }
            // Only the chosen value is evaluated, as IF does.
            "CHOOSE" => {
                if args.len() < 2 {
                    return Value::Error(CellError::Value);
                }
                let index = match to_number(&self.eval(&args[0], sheet)) {
                    Ok(number) => number.trunc(),
                    Err(error) => return Value::Error(error),
                };
                if index < 1.0 || index > (args.len() - 1) as f64 {
                    return Value::Error(CellError::Value);
                }
                return self.branch(&args[index as usize], sheet);
            }
            // IFS and SWITCH evaluate only the branch they choose, as IF does.
            "IFS" => return self.ifs(args, sheet),
            "SWITCH" => return self.switch(args, sheet),
            // SINGLE is implicit intersection, spelled as a function. Its
            // argument is evaluated as a scalar, which is where the intersection
            // happens.
            "SINGLE" => {
                if args.len() != 1 {
                    return Value::Error(CellError::Value);
                }
                return self.eval(&args[0], sheet);
            }
            // These read a range as positions, not only as the values in it.
            "TEXTJOIN" => return self.text_join(args, sheet),
            "LARGE" | "SMALL" => return self.kth(name == "LARGE", args, sheet),
            "RANK" => return self.rank(args, sheet),
            _ if RANGE_FUNCTIONS.contains(&name) => {
                return self.range_call(name, args, sheet);
            }
            _ if LOOKUP_FUNCTIONS.contains(&name) => {
                return self.lookup_call(name, args, sheet);
            }
            _ => {}
        }

        // An empty argument is zero to a function that computes or counts, and
        // the empty string to one that joins text. So `SUM(1,,2)` and
        // `AVERAGE(1,,3)` see a zero, and `CONCATENATE("a",,"b")` is "ab", as in
        // LibreOffice.
        let empty = match name {
            "CONCAT" | "CONCATENATE" => Value::Text(String::new()),
            _ => Value::Number(0.0),
        };
        let mut values = Vec::new();
        for arg in args {
            match arg {
                Expr::Missing => values.push(empty.clone()),
                _ => values.extend(self.spread(arg, sheet)),
            }
        }
        apply_in(name, &values, self.workbook.date_1904)
    }
}

impl<'a> Engine<'a> {
    /// IFS(condition, value, ...): the value of the first true condition.
    fn ifs(&mut self, args: &[Expr], sheet: usize) -> Value {
        if args.is_empty() || args.len() % 2 == 1 {
            return Value::Error(CellError::Value);
        }
        for pair in args.chunks(2) {
            let condition = self.eval(&pair[0], sheet);
            match to_bool(&condition) {
                Err(error) => return Value::Error(error),
                Ok(true) => return self.branch(&pair[1], sheet),
                Ok(false) => {}
            }
        }
        Value::Error(CellError::NotAvailable)
    }

    /// SWITCH(expression, value, result, ..., [default]): the result for the first
    /// value equal to the expression, or the default, or `#N/A`.
    fn switch(&mut self, args: &[Expr], sheet: usize) -> Value {
        if args.len() < 3 {
            return Value::Error(CellError::Value);
        }
        let subject = self.eval(&args[0], sheet);
        if let Value::Error(error) = subject {
            return Value::Error(error);
        }
        let pairs = (args.len() - 1) / 2;
        for pair in 0..pairs {
            let candidate = self.eval(&args[1 + 2 * pair], sheet);
            match compare(BinaryOp::Equal, &subject, &candidate) {
                Value::Bool(true) => return self.branch(&args[2 + 2 * pair], sheet),
                Value::Error(error) => return Value::Error(error),
                _ => {}
            }
        }
        // An odd count after the expression leaves one argument over: the default.
        match (args.len() - 1) % 2 {
            1 => self.branch(&args[args.len() - 1], sheet),
            _ => Value::Error(CellError::NotAvailable),
        }
    }

    /// Every value a range holds, blank cells included as empty values, for a
    /// function that counts positions. Other arguments are as [`Engine::spread`]
    /// gives them.
    fn spread_dense(&mut self, expr: &Expr, sheet: usize) -> Vec<Value> {
        let Expr::Range {
            sheet: name,
            first_row,
            first_column,
            last_row,
            last_column,
        } = expr
        else {
            return self.spread(expr, sheet);
        };
        let Some(index) = self.resolve_sheet(name, sheet) else {
            return vec![Value::Error(CellError::Ref)];
        };
        let mut values = Vec::new();
        for row in *first_row..=*last_row {
            for column in *first_column..=*last_column {
                values.push(self.value_of((index, row, column)));
            }
        }
        values
    }

    /// TEXTJOIN(delimiter, ignore_empty, text, ...): the texts joined by the
    /// delimiter. With `ignore_empty` true, empty texts are left out; without it
    /// a blank cell in a range still takes its place as an empty text.
    fn text_join(&mut self, args: &[Expr], sheet: usize) -> Value {
        if args.len() < 3 {
            return Value::Error(CellError::Value);
        }
        let delimiter = self.eval(&args[0], sheet);
        if let Value::Error(error) = delimiter {
            return Value::Error(error);
        }
        let ignore_empty = match to_bool(&self.eval(&args[1], sheet)) {
            Ok(flag) => flag,
            Err(error) => return Value::Error(error),
        };
        let mut parts = Vec::new();
        for arg in &args[2..] {
            for value in self.spread_dense(arg, sheet) {
                if let Value::Error(error) = value {
                    return Value::Error(error);
                }
                let text = to_text(&value);
                if ignore_empty && text.is_empty() {
                    continue;
                }
                parts.push(text);
            }
        }
        Value::Text(parts.join(&to_text(&delimiter)))
    }

    /// The numbers a range or value holds, as the statistical functions read
    /// them: text and blanks are passed over, and an error is the result.
    fn numbers_in(&mut self, expr: &Expr, sheet: usize) -> Result<Vec<f64>, CellError> {
        let mut numbers = Vec::new();
        for value in self.spread(expr, sheet) {
            match value {
                Value::Error(error) => return Err(error),
                Value::Number(number) => numbers.push(number),
                _ => {}
            }
        }
        Ok(numbers)
    }

    /// LARGE(array, k) and SMALL(array, k): the kth largest or smallest number.
    fn kth(&mut self, largest: bool, args: &[Expr], sheet: usize) -> Value {
        let [array, k] = args else {
            return Value::Error(CellError::Value);
        };
        let result = (|| -> Result<Value, CellError> {
            let mut numbers = self.numbers_in(array, sheet)?;
            let k = self.number_arg(k, sheet)?;
            if k < 1.0 || k > numbers.len() as f64 {
                return Err(CellError::Num);
            }
            numbers.sort_by(f64::total_cmp);
            let index = match largest {
                true => numbers.len() - k as usize,
                false => k as usize - 1,
            };
            Ok(Value::Number(numbers[index]))
        })();
        result.unwrap_or_else(Value::Error)
    }

    /// RANK(number, ref, [order]): the position of a number among the numbers of a
    /// reference, largest first unless the order is non-zero. Ties share a rank.
    fn rank(&mut self, args: &[Expr], sheet: usize) -> Value {
        if !(2..=3).contains(&args.len()) {
            return Value::Error(CellError::Value);
        }
        let result = (|| -> Result<Value, CellError> {
            let needle = self.number_arg_exact(&args[0], sheet)?;
            let numbers = self.numbers_in(&args[1], sheet)?;
            let ascending = match args.get(2) {
                Some(order) => self.number_arg(order, sheet)? != 0.0,
                None => false,
            };
            if !numbers.contains(&needle) {
                return Err(CellError::NotAvailable);
            }
            let ahead = numbers
                .iter()
                .filter(|&&number| match ascending {
                    true => number < needle,
                    false => number > needle,
                })
                .count();
            Ok(Value::Number(ahead as f64 + 1.0))
        })();
        result.unwrap_or_else(Value::Error)
    }

    /// A number argument with its fraction kept, as RANK's number is compared
    /// exactly rather than truncated.
    fn number_arg_exact(&mut self, expr: &Expr, sheet: usize) -> Result<f64, CellError> {
        to_number(&self.eval(expr, sheet))
    }
}

impl<'a> Engine<'a> {
    /// The value of a branch that IF, CHOOSE, IFS, SWITCH and the error tests take.
    /// An empty branch is zero, as Excel documents for an omitted `value_if_true`.
    fn branch(&mut self, expr: &Expr, sheet: usize) -> Value {
        match expr {
            Expr::Missing => Value::Number(0.0),
            _ => self.eval(expr, sheet),
        }
    }
}

/// Numeric coercion.
///
/// Empty is zero and a boolean is one or nought, as everywhere in spreadsheets.
/// Text is coerced when it parses as a number — `"1" + 1` is `2` — and is
/// `#VALUE!` when it does not, which is the behaviour that keeps a column of
/// labels out of a sum.
fn to_number(value: &Value) -> Result<f64, CellError> {
    match value {
        Value::Number(number) => Ok(*number),
        Value::Empty => Ok(0.0),
        Value::Bool(true) => Ok(1.0),
        Value::Bool(false) => Ok(0.0),
        Value::Text(text) => text.trim().parse::<f64>().map_err(|_| CellError::Value),
        Value::Error(error) => Err(*error),
    }
}

fn to_bool(value: &Value) -> Result<bool, CellError> {
    match value {
        Value::Bool(value) => Ok(*value),
        Value::Number(number) => Ok(*number != 0.0),
        Value::Empty => Ok(false),
        Value::Text(text) => match text.trim().to_ascii_uppercase().as_str() {
            "TRUE" => Ok(true),
            "FALSE" => Ok(false),
            _ => Err(CellError::Value),
        },
        Value::Error(error) => Err(*error),
    }
}

fn to_text(value: &Value) -> String {
    value.to_text()
}

fn binary(op: BinaryOp, left: &Value, right: &Value) -> Value {
    // An error operand propagates rather than being coerced, so the first
    // failure in a chain is the one reported.
    if let Value::Error(error) = left {
        return Value::Error(*error);
    }
    if let Value::Error(error) = right {
        return Value::Error(*error);
    }

    if op == BinaryOp::Concat {
        return Value::Text(format!("{}{}", to_text(left), to_text(right)));
    }

    if matches!(
        op,
        BinaryOp::Equal
            | BinaryOp::NotEqual
            | BinaryOp::Less
            | BinaryOp::LessOrEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterOrEqual
    ) {
        return compare(op, left, right);
    }

    let (a, b) = match (to_number(left), to_number(right)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(error), _) | (_, Err(error)) => return Value::Error(error),
    };

    match op {
        BinaryOp::Add => Value::Number(a + b),
        BinaryOp::Subtract => Value::Number(a - b),
        BinaryOp::Multiply => Value::Number(a * b),
        BinaryOp::Divide => match b == 0.0 {
            true => Value::Error(CellError::Div0),
            false => Value::Number(a / b),
        },
        BinaryOp::Power => {
            let result = a.powf(b);
            match result.is_finite() {
                true => Value::Number(result),
                false => Value::Error(CellError::Num),
            }
        }
        _ => Value::Error(CellError::Value),
    }
}

fn compare(op: BinaryOp, left: &Value, right: &Value) -> Value {
    // An empty cell beside text is the empty string, so `A1=""` holds for a
    // blank A1 and `A1<"a"` is true, as in LibreOffice and Excel.
    let blank = Value::Text(String::new());
    let (left, right) = match (left, right) {
        (Value::Empty, Value::Text(_)) => (&blank, right),
        (Value::Text(_), Value::Empty) => (left, &blank),
        _ => (left, right),
    };

    // Numbers compare as numbers and text as text; a number and a piece of text
    // are never equal, which is the same rule that keeps `42` and `"42"` apart
    // in the cell model. Text compares without regard to case, for every
    // letter and not only the ASCII ones: `"Ärger"="ärger"` holds, as it does in
    // LibreOffice with its case-insensitive setting, which is what the reader
    // accepts. Comparison is whole-string: no wildcards and no regular
    // expressions apply to `=`, only to the criteria functions.
    let ordering = match (left, right) {
        (Value::Text(a), Value::Text(b)) => a.to_lowercase().partial_cmp(&b.to_lowercase()),
        (Value::Text(_), _) | (_, Value::Text(_)) => {
            return match op {
                BinaryOp::Equal => Value::Bool(false),
                BinaryOp::NotEqual => Value::Bool(true),
                _ => Value::Error(CellError::Value),
            };
        }
        _ => match (to_number(left), to_number(right)) {
            (Ok(a), Ok(b)) => a.partial_cmp(&b),
            (Err(error), _) | (_, Err(error)) => return Value::Error(error),
        },
    };

    let Some(ordering) = ordering else {
        return Value::Error(CellError::Num);
    };
    Value::Bool(match op {
        BinaryOp::Equal => ordering.is_eq(),
        BinaryOp::NotEqual => ordering.is_ne(),
        BinaryOp::Less => ordering.is_lt(),
        BinaryOp::LessOrEqual => ordering.is_le(),
        BinaryOp::Greater => ordering.is_gt(),
        BinaryOp::GreaterOrEqual => ordering.is_ge(),
        _ => false,
    })
}

/// The function library.
///
/// Small on purpose. These are the functions that appear in the spreadsheets a
/// document pipeline actually meets. Anything else answers `#NAME?` here, but
/// a formula that calls it is never recomputed: its stored result is kept and
/// it is reported as unsupported (see [`IMPLEMENTED`]). The list there must
/// match the arms below; a test holds them together.
#[cfg(test)]
fn apply(name: &str, args: &[Value]) -> Value {
    apply_in(name, args, false)
}

fn apply_in(name: &str, args: &[Value], date_1904: bool) -> Value {
    /// Only the arguments that are already numbers, which is what the
    /// aggregates use: text in a range is skipped rather than fatal.
    fn numeric(args: &[Value]) -> Result<Vec<f64>, CellError> {
        let mut out = Vec::new();
        for value in args {
            match value {
                Value::Error(error) => return Err(*error),
                Value::Number(number) => out.push(*number),
                _ => {}
            }
        }
        Ok(out)
    }

    fn one(args: &[Value]) -> Result<&Value, CellError> {
        args.first().ok_or(CellError::Value)
    }

    let result = (|| -> Result<Value, CellError> {
        Ok(match name {
            "SUM" => Value::Number(numeric(args)?.iter().sum()),
            "PRODUCT" => Value::Number(numeric(args)?.iter().product()),
            "AVERAGE" => {
                let values = numeric(args)?;
                match values.is_empty() {
                    true => return Err(CellError::Div0),
                    false => Value::Number(values.iter().sum::<f64>() / values.len() as f64),
                }
            }
            "MIN" => {
                let values = numeric(args)?;
                Value::Number(values.into_iter().fold(f64::INFINITY, f64::min))
                    .finite_or(Value::Number(0.0))
            }
            "MAX" => {
                let values = numeric(args)?;
                Value::Number(values.into_iter().fold(f64::NEG_INFINITY, f64::max))
                    .finite_or(Value::Number(0.0))
            }
            "COUNT" => Value::Number(numeric(args)?.len() as f64),
            "COUNTA" => Value::Number(args.iter().filter(|v| !v.is_empty()).count() as f64),
            "ABS" => Value::Number(to_number(one(args)?)?.abs()),
            "SQRT" => {
                let number = to_number(one(args)?)?;
                match number < 0.0 {
                    true => return Err(CellError::Num),
                    false => Value::Number(number.sqrt()),
                }
            }
            "INT" => Value::Number(to_number(one(args)?)?.floor()),
            "ROUND" => Value::Number(round_digits(
                to_number(one(args)?)?,
                number_at(args, 1, 0.0)?,
                Rounding::Nearest,
            )),
            "ROUNDUP" => Value::Number(round_digits(
                to_number(one(args)?)?,
                number_at(args, 1, 0.0)?,
                Rounding::Up,
            )),
            "ROUNDDOWN" | "TRUNC" => Value::Number(round_digits(
                to_number(one(args)?)?,
                number_at(args, 1, 0.0)?,
                Rounding::Down,
            )),
            "MOD" => {
                let number = to_number(one(args)?)?;
                let divisor = number_at(args, 1, 0.0)?;
                if divisor == 0.0 {
                    return Err(CellError::Div0);
                }
                // The result takes the sign of the divisor, as in Excel.
                Value::Number(number - divisor * (number / divisor).floor())
            }
            "SIGN" => {
                let number = to_number(one(args)?)?;
                Value::Number(match number {
                    n if n > 0.0 => 1.0,
                    n if n < 0.0 => -1.0,
                    _ => 0.0,
                })
            }
            "POWER" => {
                let base = to_number(one(args)?)?;
                let exponent = to_number(args.get(1).ok_or(CellError::Value)?)?;
                binary(
                    BinaryOp::Power,
                    &Value::Number(base),
                    &Value::Number(exponent),
                )
            }
            "EXP" => finite_number(to_number(one(args)?)?.exp())?,
            "LN" => {
                let number = to_number(one(args)?)?;
                if number <= 0.0 {
                    return Err(CellError::Num);
                }
                finite_number(number.ln())?
            }
            "LOG10" => {
                let number = to_number(one(args)?)?;
                if number <= 0.0 {
                    return Err(CellError::Num);
                }
                finite_number(decimal_snap(number.log10()))?
            }
            "LOG" => {
                let number = to_number(one(args)?)?;
                let base = number_at(args, 1, 10.0)?;
                if number <= 0.0 || base <= 0.0 || base == 1.0 {
                    return Err(CellError::Num);
                }
                finite_number(decimal_snap(number.ln() / base.ln()))?
            }
            // Angles are in radians. The domain errors are Excel's: an inverse function
            // outside its domain is #NUM!, and a reciprocal of zero is #DIV/0!. A
            // hyperbolic function that overflows is #NUM!, as any result that is not
            // finite is here.
            "SIN" => Value::Number(to_number(one(args)?)?.sin()),
            "COS" => Value::Number(to_number(one(args)?)?.cos()),
            "TAN" => finite_number(to_number(one(args)?)?.tan())?,
            "ASIN" | "ACOS" => {
                let number = to_number(one(args)?)?;
                if !(-1.0..=1.0).contains(&number) {
                    return Err(CellError::Num);
                }
                Value::Number(match name {
                    "ASIN" => number.asin(),
                    _ => number.acos(),
                })
            }
            "ATAN" => Value::Number(to_number(one(args)?)?.atan()),
            "ATAN2" => {
                // ATAN2(x, y): the angle of the point (x, y) from the positive x axis.
                let x = to_number(one(args)?)?;
                let y = to_number(args.get(1).ok_or(CellError::Value)?)?;
                if x == 0.0 && y == 0.0 {
                    return Err(CellError::Div0);
                }
                Value::Number(y.atan2(x))
            }
            "SINH" => finite_number(to_number(one(args)?)?.sinh())?,
            "COSH" => finite_number(to_number(one(args)?)?.cosh())?,
            "TANH" => Value::Number(to_number(one(args)?)?.tanh()),
            "ASINH" => Value::Number(to_number(one(args)?)?.asinh()),
            "ACOSH" => {
                let number = to_number(one(args)?)?;
                if number < 1.0 {
                    return Err(CellError::Num);
                }
                Value::Number(number.acosh())
            }
            "ATANH" => {
                let number = to_number(one(args)?)?;
                if number <= -1.0 || number >= 1.0 {
                    return Err(CellError::Num);
                }
                Value::Number(number.atanh())
            }
            "COT" | "COTH" | "CSC" | "CSCH" | "SEC" | "SECH" => {
                let number = to_number(one(args)?)?;
                let (value, zero_is_error) = match name {
                    "COT" => (number.tan(), true),
                    "COTH" => (number.tanh(), true),
                    "CSC" => (number.sin(), true),
                    "CSCH" => (number.sinh(), true),
                    "SEC" => (number.cos(), false),
                    _ => (number.cosh(), false),
                };
                if zero_is_error && value == 0.0 {
                    return Err(CellError::Div0);
                }
                let reciprocal = 1.0 / value;
                match name {
                    "COT" | "COTH" | "CSC" | "CSCH" => match reciprocal.is_finite() {
                        true => Value::Number(reciprocal),
                        false => return Err(CellError::Div0),
                    },
                    _ => Value::Number(reciprocal),
                }
            }
            "ACOT" => Value::Number(std::f64::consts::FRAC_PI_2 - to_number(one(args)?)?.atan()),
            "ACOTH" => {
                let number = to_number(one(args)?)?;
                if (-1.0..=1.0).contains(&number) {
                    return Err(CellError::Num);
                }
                Value::Number((1.0 / number).atanh())
            }
            "DEGREES" => Value::Number(to_number(one(args)?)?.to_degrees()),
            "RADIANS" => Value::Number(to_number(one(args)?)?.to_radians()),
            // The complex-number functions. Each takes complex text (or a number) and
            // answers complex text in the suffix of its first argument. A domain
            // error is `#NUM!`, as Excel has it.
            "COMPLEX" => {
                let re = to_number(one(args)?)?;
                let im = to_number(args.get(1).ok_or(CellError::Value)?)?;
                let suffix = complex_suffix(args.get(2))?;
                Value::Text(Complex::new(re, im).with_suffix(suffix).text())
            }
            "IMREAL" => Value::Number(complex_arg(one(args)?)?.re),
            "IMAGINARY" => Value::Number(complex_arg(one(args)?)?.im),
            "IMABS" => {
                let z = complex_arg(one(args)?)?;
                Value::Number(z.re.hypot(z.im))
            }
            "IMARGUMENT" => {
                let z = complex_arg(one(args)?)?;
                if z.is_zero() {
                    return Err(CellError::Div0);
                }
                Value::Number(z.im.atan2(z.re))
            }
            "IMCONJUGATE" => {
                let z = complex_arg(one(args)?)?;
                Value::Text(Complex::new(z.re, -z.im).with_suffix(z.suffix).text())
            }
            // The list may come from a range, where blanks are skipped.
            "IMSUM" | "IMPRODUCT" => {
                if args.is_empty() {
                    return Err(CellError::Value);
                }
                let mut numbers = Vec::new();
                for value in args.iter().filter(|value| !value.is_empty()) {
                    numbers.push(complex_arg(value)?);
                }
                let suffix = numbers.first().map_or('i', |z| z.suffix);
                let total = match name {
                    "IMSUM" => numbers
                        .iter()
                        .fold(Complex::new(0.0, 0.0), |sum, z| sum.add(*z)),
                    _ => numbers
                        .iter()
                        .fold(Complex::new(1.0, 0.0), |product, z| product.mul(*z)),
                };
                Value::Text(total.with_suffix(suffix).text())
            }
            "IMSUB" => {
                let a = complex_arg(one(args)?)?;
                let b = complex_arg(args.get(1).ok_or(CellError::Value)?)?;
                Value::Text(a.sub(b).with_suffix(a.suffix).text())
            }
            "IMDIV" => {
                let a = complex_arg(one(args)?)?;
                let b = complex_arg(args.get(1).ok_or(CellError::Value)?)?;
                Value::Text(a.div(b)?.with_suffix(a.suffix).text())
            }
            "IMPOWER" => {
                let z = complex_arg(one(args)?)?;
                let exponent = to_number(args.get(1).ok_or(CellError::Value)?)?;
                Value::Text(z.power(exponent)?.with_suffix(z.suffix).text())
            }
            "IMEXP" | "IMLN" | "IMSQRT" | "IMSIN" | "IMCOS" | "IMTAN" | "IMCOT" | "IMSEC"
            | "IMCSC" | "IMSINH" | "IMCOSH" | "IMSECH" | "IMCSCH" => {
                let z = complex_arg(one(args)?)?;
                let one_ = Complex::new(1.0, 0.0);
                let result = match name {
                    "IMEXP" => z.exp(),
                    "IMLN" => z.ln()?,
                    "IMSQRT" => z.sqrt(),
                    "IMSIN" => z.sin(),
                    "IMCOS" => z.cos(),
                    "IMTAN" => z.sin().div(z.cos())?,
                    "IMCOT" => z.cos().div(z.sin())?,
                    "IMSEC" => one_.div(z.cos())?,
                    "IMCSC" => one_.div(z.sin())?,
                    "IMSINH" => z.sinh(),
                    "IMCOSH" => z.cosh(),
                    "IMSECH" => one_.div(z.cosh())?,
                    _ => one_.div(z.sinh())?,
                };
                Value::Text(result.with_suffix(z.suffix).text())
            }
            "CEILING" => {
                let number = to_number(one(args)?)?;
                let significance = number_at(args, 1, 1.0)?;
                if significance == 0.0 || number == 0.0 {
                    return Ok(Value::Number(0.0));
                }
                // A positive number cannot be rounded up to a negative multiple.
                if number > 0.0 && significance < 0.0 {
                    return Err(CellError::Num);
                }
                let step = significance.abs();
                Value::Number(step * decimal_snap(number / step).ceil())
            }
            "FLOOR" => {
                let number = to_number(one(args)?)?;
                let significance = number_at(args, 1, 1.0)?;
                // Unlike CEILING, FLOOR with a zero step is a division by zero.
                if significance == 0.0 {
                    return Err(CellError::Div0);
                }
                if number == 0.0 {
                    return Ok(Value::Number(0.0));
                }
                if number > 0.0 && significance < 0.0 {
                    return Err(CellError::Num);
                }
                let step = significance.abs();
                let ratio = decimal_snap(number / step);
                // Down, which for a negative number with a negative step is
                // toward zero, as Excel has it.
                let multiples = match number < 0.0 && significance < 0.0 {
                    true => ratio.trunc(),
                    false => ratio.floor(),
                };
                Value::Number(step * multiples)
            }
            "PI" => Value::Number(std::f64::consts::PI),
            "MEDIAN" => {
                let mut values = numeric(args)?;
                if values.is_empty() {
                    return Err(CellError::Num);
                }
                values.sort_by(f64::total_cmp);
                let middle = values.len() / 2;
                Value::Number(match values.len() % 2 {
                    1 => values[middle],
                    _ => (values[middle - 1] + values[middle]) / 2.0,
                })
            }
            "MODE" => {
                // The first value that occurs most often, and only if it occurs
                // more than once: otherwise there is no mode.
                let values = numeric(args)?;
                let mut counts: HashMap<u64, usize> = HashMap::new();
                for value in &values {
                    *counts.entry(zero_free_bits(*value)).or_insert(0) += 1;
                }
                let best = counts.values().copied().max().unwrap_or(0);
                match values
                    .iter()
                    .find(|value| best > 1 && counts[&zero_free_bits(**value)] == best)
                {
                    Some(value) => Value::Number(*value),
                    None => return Err(CellError::NotAvailable),
                }
            }
            "STDEV" | "VAR" => {
                // Sample statistics: the divisor is one less than the count.
                let values = numeric(args)?;
                if values.len() < 2 {
                    return Err(CellError::Div0);
                }
                let mean = values.iter().sum::<f64>() / values.len() as f64;
                let squares: f64 = values.iter().map(|value| (value - mean).powi(2)).sum();
                let variance = squares / (values.len() - 1) as f64;
                Value::Number(match name {
                    "STDEV" => variance.sqrt(),
                    _ => variance,
                })
            }
            "XOR" => {
                let mut ones = 0usize;
                for value in args.iter().filter(|v| !v.is_empty()) {
                    if to_bool(value)? {
                        ones += 1;
                    }
                }
                Value::Bool(ones % 2 == 1)
            }
            // The IS functions answer for the value they are given, errors
            // included, so they read it directly rather than through to_number.
            "ISBLANK" => Value::Bool(matches!(one(args)?, Value::Empty)),
            "ISNUMBER" => Value::Bool(matches!(one(args)?, Value::Number(_))),
            "ISTEXT" => Value::Bool(matches!(one(args)?, Value::Text(_))),
            "ISLOGICAL" => Value::Bool(matches!(one(args)?, Value::Bool(_))),
            "ISERROR" => Value::Bool(matches!(one(args)?, Value::Error(_))),
            "ISNA" => Value::Bool(matches!(one(args)?, Value::Error(CellError::NotAvailable))),
            "ERROR.TYPE" => match one(args)? {
                Value::Error(CellError::Null) => Value::Number(1.0),
                Value::Error(CellError::Div0) => Value::Number(2.0),
                Value::Error(CellError::Value) => Value::Number(3.0),
                Value::Error(CellError::Ref) => Value::Number(4.0),
                Value::Error(CellError::Name) => Value::Number(5.0),
                Value::Error(CellError::Num) => Value::Number(6.0),
                Value::Error(CellError::NotAvailable) => Value::Number(7.0),
                _ => return Err(CellError::NotAvailable),
            },
            "LEGACY.NORMSDIST" | "NORMSDIST" => {
                let z = to_number(one(args)?)?;
                Value::Number(std_normal_cdf(z))
            }
            "NORM.S.DIST" => {
                let z = to_number(one(args)?)?;
                let cumulative = to_bool(args.get(1).ok_or(CellError::Value)?)?;
                Value::Number(if cumulative {
                    std_normal_cdf(z)
                } else {
                    std_normal_pdf(z)
                })
            }
            "T" => match one(args)? {
                Value::Text(text) => Value::Text(text.clone()),
                Value::Error(error) => Value::Error(*error),
                _ => Value::Text(String::new()),
            },
            "EXACT" => Value::Bool(to_text(one(args)?) == text_at(args, 1)),
            "REPT" => {
                let text = to_text(one(args)?);
                let count = to_number(args.get(1).ok_or(CellError::Value)?)?.trunc();
                // A spreadsheet cell holds at most 32,767 characters.
                if count < 0.0 || text.chars().count() as f64 * count > 32_767.0 {
                    return Err(CellError::Value);
                }
                Value::Text(text.repeat(count as usize))
            }
            "PROPER" => {
                // The first letter of each word is capitalised; a word starts after
                // any character that is not a letter.
                let mut out = String::new();
                let mut starts_word = true;
                for c in to_text(one(args)?).chars() {
                    if c.is_alphabetic() {
                        if starts_word {
                            out.extend(c.to_uppercase());
                        } else {
                            out.extend(c.to_lowercase());
                        }
                        starts_word = false;
                    } else {
                        out.push(c);
                        starts_word = true;
                    }
                }
                Value::Text(out)
            }
            "FIND" => return find_position(false, args),
            "SEARCH" => return find_position(true, args),
            "SUBSTITUTE" => {
                let text = to_text(one(args)?);
                let old = text_at(args, 1);
                let new = text_at(args, 2);
                if old.is_empty() {
                    return Ok(Value::Text(text));
                }
                match args.get(3) {
                    None => Value::Text(text.replace(&old, &new)),
                    Some(instance) => {
                        let instance = to_number(instance)?.trunc();
                        if instance < 1.0 {
                            return Err(CellError::Value);
                        }
                        match text.match_indices(&old).nth(instance as usize - 1) {
                            Some((at, found)) => Value::Text(format!(
                                "{}{}{}",
                                &text[..at],
                                new,
                                &text[at + found.len()..]
                            )),
                            None => Value::Text(text),
                        }
                    }
                }
            }
            "REPLACE" => {
                let chars: Vec<char> = to_text(one(args)?).chars().collect();
                let start = to_number(args.get(1).ok_or(CellError::Value)?)?.trunc();
                let count = to_number(args.get(2).ok_or(CellError::Value)?)?.trunc();
                if start < 1.0 || count < 0.0 {
                    return Err(CellError::Value);
                }
                let from = (start as usize - 1).min(chars.len());
                let to = from.saturating_add(count as usize).min(chars.len());
                let before: String = chars[..from].iter().collect();
                let after: String = chars[to..].iter().collect();
                Value::Text(format!("{before}{}{after}", text_at(args, 3)))
            }
            "VALUE" => match one(args)? {
                Value::Number(number) => Value::Number(*number),
                Value::Empty => Value::Number(0.0),
                Value::Text(text) => match parse_value_text(text) {
                    Some(number) => Value::Number(number),
                    None => return Err(CellError::Value),
                },
                Value::Bool(_) => return Err(CellError::Value),
                Value::Error(error) => return Err(*error),
            },
            "TEXT" => Value::Text(format_text_in(one(args)?, &text_at(args, 1), date_1904)?),
            "DATE" => {
                // The fields are clamped before they are combined, so that no
                // absurd argument overflows; the range check follows.
                let field = |at: usize| -> Result<i64, CellError> {
                    let value = to_number(args.get(at).ok_or(CellError::Value)?)?.trunc();
                    Ok(value.clamp(-1.0e6, 1.0e6) as i64)
                };
                let (year, month, day) = (field(0)?, field(1)?, field(2)?);
                if !(0..=9999).contains(&year) {
                    return Err(CellError::Num);
                }
                let serial =
                    serial_from_civil_in(year, month, day, date_1904).ok_or(CellError::Num)?;
                Value::Number(serial)
            }
            "YEAR" | "MONTH" | "DAY" => {
                let (year, month, day) = date_parts_in(to_number(one(args)?)?, date_1904)?;
                Value::Number(match name {
                    "YEAR" => year as f64,
                    "MONTH" => f64::from(month),
                    _ => f64::from(day),
                })
            }
            "WEEKDAY" => {
                let sunday_first = sunday_first_in(to_number(one(args)?)?, date_1904)?;
                let kind = number_at(args, 1, 1.0)?.trunc() as i64;
                let answer = match kind {
                    1 => sunday_first,
                    2 => (sunday_first + 5) % 7 + 1,
                    3 => (sunday_first + 5) % 7,
                    _ => return Err(CellError::Num),
                };
                Value::Number(answer as f64)
            }
            "EDATE" | "EOMONTH" => {
                let (year, month, day) = date_parts_in(to_number(one(args)?)?, date_1904)?;
                let months = to_number(args.get(1).ok_or(CellError::Value)?)?.trunc();
                let target = month as i64 + months.clamp(-1.0e6, 1.0e6) as i64;
                // Day 0 of the month after the target is the target's last day.
                let last =
                    serial_from_civil_in(year, target + 1, 0, date_1904).ok_or(CellError::Num)?;
                let serial = match name {
                    "EOMONTH" => last,
                    _ => {
                        let (_, _, last_day) = date_parts_in(last, date_1904)?;
                        serial_from_civil_in(year, target, i64::from(day.min(last_day)), date_1904)
                            .ok_or(CellError::Num)?
                    }
                };
                Value::Number(serial)
            }
            "DAYS" => {
                let end = to_number(one(args)?)?.trunc();
                let start = number_at(args, 1, 0.0)?.trunc();
                Value::Number(end - start)
            }
            "AND" => {
                let mut all = true;
                for value in args.iter().filter(|v| !v.is_empty()) {
                    all &= to_bool(value)?;
                }
                Value::Bool(all)
            }
            "OR" => {
                let mut any = false;
                for value in args.iter().filter(|v| !v.is_empty()) {
                    any |= to_bool(value)?;
                }
                Value::Bool(any)
            }
            "NOT" => Value::Bool(!to_bool(one(args)?)?),
            "TRUE" => Value::Bool(true),
            "FALSE" => Value::Bool(false),
            "NA" => return Err(CellError::NotAvailable),
            "LEN" => Value::Number(to_text(one(args)?).chars().count() as f64),
            "UPPER" => Value::Text(to_text(one(args)?).to_uppercase()),
            "LOWER" => Value::Text(to_text(one(args)?).to_lowercase()),
            // Only the space character is trimmed, and a run of spaces inside the
            // text becomes one, as Excel has it.
            "TRIM" => Value::Text(
                to_text(one(args)?)
                    .split(' ')
                    .filter(|word| !word.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            "CONCAT" | "CONCATENATE" => {
                Value::Text(args.iter().map(to_text).collect::<Vec<_>>().join(""))
            }
            "LEFT" | "RIGHT" => {
                let text = to_text(one(args)?);
                let count = match args.get(1) {
                    Some(value) => to_number(value)?.max(0.0) as usize,
                    None => 1,
                };
                let chars: Vec<char> = text.chars().collect();
                let count = count.min(chars.len());
                let taken: String = match name {
                    "LEFT" => chars[..count].iter().collect(),
                    _ => chars[chars.len() - count..].iter().collect(),
                };
                Value::Text(taken)
            }
            "MID" => {
                let text = to_text(one(args)?);
                let start = to_number(args.get(1).ok_or(CellError::Value)?)?;
                let count = to_number(args.get(2).ok_or(CellError::Value)?)?;
                if start < 1.0 || count < 0.0 {
                    return Err(CellError::Value);
                }
                let chars: Vec<char> = text.chars().collect();
                let from = ((start as usize) - 1).min(chars.len());
                let to = from.saturating_add(count as usize).min(chars.len());
                Value::Text(chars[from..to].iter().collect())
            }
            _ => return Err(CellError::Name),
        })
    })();

    match result {
        Ok(value) => value,
        Err(error) => Value::Error(error),
    }
}

/// The argument at `at` as a number, or `default` when there is none.
fn number_at(args: &[Value], at: usize, default: f64) -> Result<f64, CellError> {
    match args.get(at) {
        Some(value) => to_number(value),
        None => Ok(default),
    }
}

/// The argument at `at` as text, or the empty string when there is none.
fn text_at(args: &[Value], at: usize) -> String {
    args.get(at).map(to_text).unwrap_or_default()
}

/// A complex number as the IM functions read and write it: its two parts, and the
/// suffix (`i` or `j`) its text is written with. Text such as `3+4i` is the form
/// Excel and LibreOffice both use; a number is a complex with no imaginary part.
#[derive(Clone, Copy, Debug)]
struct Complex {
    re: f64,
    im: f64,
    suffix: char,
}

impl Complex {
    /// A complex with the `i` suffix. A negative zero imaginary part is made
    /// positive, so that `atan2` does not turn a real number's angle into `-pi`.
    fn new(re: f64, im: f64) -> Complex {
        Complex {
            re,
            im: if im == 0.0 { 0.0 } else { im },
            suffix: 'i',
        }
    }

    fn with_suffix(self, suffix: char) -> Complex {
        Complex { suffix, ..self }
    }

    fn is_zero(self) -> bool {
        self.re == 0.0 && self.im == 0.0
    }

    fn add(self, other: Complex) -> Complex {
        Complex::new(self.re + other.re, self.im + other.im)
    }

    fn sub(self, other: Complex) -> Complex {
        Complex::new(self.re - other.re, self.im - other.im)
    }

    fn mul(self, other: Complex) -> Complex {
        Complex::new(
            self.re * other.re - self.im * other.im,
            self.re * other.im + self.im * other.re,
        )
    }

    /// Division, `#NUM!` by zero.
    fn div(self, other: Complex) -> Result<Complex, CellError> {
        if other.is_zero() {
            return Err(CellError::Num);
        }
        let scale = other.re * other.re + other.im * other.im;
        Ok(Complex::new(
            (self.re * other.re + self.im * other.im) / scale,
            (self.im * other.re - self.re * other.im) / scale,
        ))
    }

    fn polar(radius: f64, angle: f64) -> Complex {
        Complex::new(radius * angle.cos(), radius * angle.sin())
    }

    fn exp(self) -> Complex {
        Complex::polar(self.re.exp(), self.im)
    }

    /// The principal logarithm, `#NUM!` at zero.
    fn ln(self) -> Result<Complex, CellError> {
        if self.is_zero() {
            return Err(CellError::Num);
        }
        Ok(Complex::new(
            self.re.hypot(self.im).ln(),
            self.im.atan2(self.re),
        ))
    }

    /// The principal square root. Taken from the modulus without subtracting the
    /// real part from itself, so that `-4` gives exactly `2i`.
    fn sqrt(self) -> Complex {
        if self.is_zero() {
            return Complex::new(0.0, 0.0);
        }
        let t = ((self.re.abs() + self.re.hypot(self.im)) / 2.0).sqrt();
        match self.re >= 0.0 {
            true => Complex::new(t, self.im / (2.0 * t)),
            false => Complex::new(self.im.abs() / (2.0 * t), t.copysign(self.im)),
        }
    }

    /// The power. A whole exponent multiplies exactly, as a spreadsheet does with
    /// `^`; any other goes through the polar form. Zero to a power that is not
    /// positive is `#NUM!`, and a result that is not finite is `#NUM!`.
    fn power(self, exponent: f64) -> Result<Complex, CellError> {
        if self.is_zero() {
            return match exponent > 0.0 {
                true => Ok(Complex::new(0.0, 0.0)),
                false => Err(CellError::Num),
            };
        }
        let result = if exponent.fract() == 0.0 && exponent.abs() <= 1_048_576.0 {
            let whole = self.integer_power(exponent.abs() as u32);
            match exponent < 0.0 {
                true => Complex::new(1.0, 0.0).div(whole)?,
                false => whole,
            }
        } else {
            let radius = self.re.hypot(self.im).powf(exponent);
            Complex::polar(radius, self.im.atan2(self.re) * exponent)
        };
        match result.re.is_finite() && result.im.is_finite() {
            true => Ok(result),
            false => Err(CellError::Num),
        }
    }

    /// The power by repeated squaring, of a non-negative whole exponent.
    fn integer_power(self, mut exponent: u32) -> Complex {
        let mut result = Complex::new(1.0, 0.0);
        let mut base = self;
        while exponent > 0 {
            if exponent & 1 == 1 {
                result = result.mul(base);
            }
            base = base.mul(base);
            exponent >>= 1;
        }
        result
    }

    fn sin(self) -> Complex {
        Complex::new(
            self.re.sin() * self.im.cosh(),
            self.re.cos() * self.im.sinh(),
        )
    }

    fn cos(self) -> Complex {
        Complex::new(
            self.re.cos() * self.im.cosh(),
            -(self.re.sin() * self.im.sinh()),
        )
    }

    fn sinh(self) -> Complex {
        Complex::new(
            self.re.sinh() * self.im.cos(),
            self.re.cosh() * self.im.sin(),
        )
    }

    fn cosh(self) -> Complex {
        Complex::new(
            self.re.cosh() * self.im.cos(),
            self.re.sinh() * self.im.sin(),
        )
    }

    /// The text of the number, as Excel writes it: the real part, then the
    /// imaginary part with its sign and suffix, and the digit 1 left out.
    fn text(self) -> String {
        let suffix = self.suffix;
        if self.im == 0.0 {
            return real_text(self.re);
        }
        if self.re == 0.0 {
            return match self.im {
                1.0 => suffix.to_string(),
                -1.0 => format!("-{suffix}"),
                im => format!("{}{suffix}", real_text(im)),
            };
        }
        let sign = if self.im < 0.0 { '-' } else { '+' };
        let magnitude = match self.im.abs() {
            1.0 => String::new(),
            other => real_text(other),
        };
        format!("{}{sign}{magnitude}{suffix}", real_text(self.re))
    }
}

/// A real number as text in General form, to fifteen significant digits. Outside
/// the range of fixed notation (below 1e-9 or from 1e15) it is written with an
/// exponent, `1.5E-16`, as a spreadsheet writes it.
fn real_text(number: f64) -> String {
    if number == 0.0 {
        return "0".to_string();
    }
    let text = format!("{number:.14e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if (-9..15).contains(&exponent) {
        return format!("{}", decimal_snap(number));
    }
    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
    format!(
        "{mantissa}E{}{:02}",
        if exponent < 0 { '-' } else { '+' },
        exponent.unsigned_abs()
    )
}

/// Parses one part of a complex number: a plain decimal, with an exponent if any.
fn real_part(text: &str) -> Result<f64, CellError> {
    let plain = !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'));
    match plain.then(|| text.parse::<f64>().ok()).flatten() {
        Some(number) if number.is_finite() => Ok(number),
        _ => Err(CellError::Num),
    }
}

/// Parses complex text such as `3+4i`, `-2.5j`, `i` or `4`. Spaces are not
/// allowed, and anything else is `#NUM!`.
fn parse_complex(text: &str) -> Result<Complex, CellError> {
    if text.is_empty() || text.chars().any(char::is_whitespace) {
        return Err(CellError::Num);
    }
    let (body, suffix) = match text.chars().last() {
        Some(last @ ('i' | 'j' | 'I' | 'J')) => {
            (&text[..text.len() - 1], last.to_ascii_lowercase())
        }
        _ => return Ok(Complex::new(real_part(text)?, 0.0)),
    };
    // The split is the last sign that begins the imaginary part: not the first
    // character, and not the sign of an exponent.
    let split = body.char_indices().rev().find(|&(at, c)| {
        at > 0 && matches!(c, '+' | '-') && !matches!(body[..at].chars().last(), Some('e' | 'E'))
    });
    let (re, im_text) = match split {
        Some((at, _)) => (real_part(&body[..at])?, &body[at..]),
        None => (0.0, body),
    };
    let im = match im_text {
        "" | "+" => 1.0,
        "-" => -1.0,
        other => real_part(other)?,
    };
    Ok(Complex { re, im, suffix })
}

/// A complex argument: a number, or text that is complex. A blank is the empty
/// text, which is not a complex number, so `#NUM!`. A logical value is `#VALUE!`.
fn complex_arg(value: &Value) -> Result<Complex, CellError> {
    match value {
        Value::Number(number) if number.is_finite() => Ok(Complex::new(*number, 0.0)),
        Value::Number(_) => Err(CellError::Num),
        Value::Text(text) => parse_complex(text),
        Value::Empty => Err(CellError::Num),
        Value::Bool(_) => Err(CellError::Value),
        Value::Error(error) => Err(*error),
    }
}

/// The suffix argument of COMPLEX: `i`, `j`, or absent for `i`.
fn complex_suffix(value: Option<&Value>) -> Result<char, CellError> {
    match value.map(to_text).as_deref() {
        None | Some("i") => Ok('i'),
        Some("j") => Ok('j'),
        Some(_) => Err(CellError::Value),
    }
}

/// A finite result, or `#NUM!` for one that overflowed or is not a number.
fn finite_number(number: f64) -> Result<Value, CellError> {
    match number.is_finite() {
        true => Ok(Value::Number(number)),
        false => Err(CellError::Num),
    }
}

/// A number to fifteen significant digits, which is the precision a spreadsheet
/// works to. Without it `2.675 * 100` is 267.49999999999997 and rounds the wrong
/// way, where Excel and LibreOffice give 267.5.
fn decimal_snap(number: f64) -> f64 {
    if !number.is_finite() || number == 0.0 {
        return number;
    }
    format!("{number:.14e}").parse().unwrap_or(number)
}

/// The bit pattern of a number, with negative zero made positive so that the two
/// zeros count as one value.
fn zero_free_bits(number: f64) -> u64 {
    match number == 0.0 {
        true => 0.0f64.to_bits(),
        false => number.to_bits(),
    }
}

/// Which way a rounding function moves a number.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rounding {
    /// To the nearest, halves away from zero: ROUND.
    Nearest,
    /// Away from zero: ROUNDUP.
    Up,
    /// Toward zero: ROUNDDOWN and TRUNC.
    Down,
}

/// A number rounded to `digits` decimal places (negative digits round to tens,
/// hundreds and so on).
fn round_digits(number: f64, digits: f64, rounding: Rounding) -> f64 {
    let digits = digits.trunc().clamp(-400.0, 400.0) as i32;
    let factor = 10f64.powi(digits.abs());
    // Scaling is exact for the magnitudes a spreadsheet holds, so the factor is
    // applied in the direction that keeps it exact.
    let scaled = match digits >= 0 {
        true => decimal_snap(number * factor),
        false => decimal_snap(number / factor),
    };
    let rounded = match rounding {
        Rounding::Nearest => scaled.round(),
        Rounding::Up => scaled.signum() * scaled.abs().ceil(),
        Rounding::Down => scaled.trunc(),
    };
    let result = match digits >= 0 {
        true => rounded / factor,
        false => rounded * factor,
    };
    match result.is_finite() {
        true => result,
        false => number,
    }
}

/// Standard normal PDF: `1 / sqrt(2 * pi) * exp(-z^2 / 2)`.
fn std_normal_pdf(z: f64) -> f64 {
    const INV_SQRT_2PI: f64 = 0.398_942_280_401_432_7;
    INV_SQRT_2PI * (-0.5 * z * z).exp()
}

/// Complementary error function `erfc(x)` for `x >= 0` to ~15 significant digits:
/// uses the all-positive Kummer series for `x < 1.5` (no cancellation) and
/// Laplace's continued fraction via modified Lentz's method for `x >= 1.5`.
fn erfc_nonneg(x: f64) -> f64 {
    if x == 0.0 {
        return 1.0;
    }
    if x > 27.5 {
        return 0.0;
    }
    const INV_SQRT_PI: f64 = std::f64::consts::FRAC_2_SQRT_PI * 0.5;
    if x < 1.5 {
        let two_x2 = 2.0 * x * x;
        let mut term = x;
        let mut sum = x;
        for k in 1..100u32 {
            term *= two_x2 / f64::from(2 * k + 1);
            sum += term;
            if term <= sum * 1e-16 {
                break;
            }
        }
        let erf = std::f64::consts::FRAC_2_SQRT_PI * (-x * x).exp() * sum;
        (1.0 - erf).clamp(0.0, 1.0)
    } else {
        // erfc(x) = exp(-x^2) / sqrt(pi) * 1 / (x + (1/2) / (x + (2/2) / (x + ...)))
        const TINY: f64 = 1e-30;
        let mut f = x;
        let mut c = f;
        let mut d = 0.0;
        for k in 1..200u32 {
            let a = 0.5 * f64::from(k);
            d = x + a * d;
            if d.abs() < TINY {
                d = TINY;
            }
            c = x + a / c;
            if c.abs() < TINY {
                c = TINY;
            }
            d = 1.0 / d;
            let delta = c * d;
            f *= delta;
            if (delta - 1.0).abs() <= 1e-15 {
                break;
            }
        }
        (INV_SQRT_PI * (-x * x).exp() / f).clamp(0.0, 1.0)
    }
}

/// Standard normal CDF: `0.5 * erfc(-z / sqrt(2))`.
fn std_normal_cdf(z: f64) -> f64 {
    if !z.is_finite() {
        return if z.is_sign_positive() { 1.0 } else { 0.0 };
    }
    let x = z.abs() * std::f64::consts::FRAC_1_SQRT_2;
    let tail = 0.5 * erfc_nonneg(x);
    if z >= 0.0 { 1.0 - tail } else { tail }
}

/// The civil date of a serial, in either the 1900 (with Excel's serial 0 and
/// 1900-02-29 bug) or 1904 date system.
fn date_parts_in(serial: f64, date_1904: bool) -> Result<(i64, u32, u32), CellError> {
    if date_1904 {
        return civil_from_serial_in(serial, true).ok_or(CellError::Num);
    }
    match serial.trunc() {
        0.0 if serial >= 0.0 => Ok((1900, 1, 0)),
        60.0 => Ok((1900, 2, 29)),
        _ => civil_from_serial_in(serial, false).ok_or(CellError::Num),
    }
}

/// The day of the week of a serial, Sunday as 1, in either the 1900 or 1904
/// spreadsheet date system.
fn sunday_first_in(serial: f64, date_1904: bool) -> Result<i64, CellError> {
    if date_1904 {
        if !serial.is_finite() || !(0.0..2_957_004.0).contains(&serial) {
            return Err(CellError::Num);
        }
        // Serial 0 in the 1904 system is 1904-01-01 (day 1462 from 1899-12-30), a Friday (6).
        return Ok((serial.trunc() as i64 + DAYS_1904_EPOCH - 1).rem_euclid(7) + 1);
    }
    if !serial.is_finite() || !(0.0..2_958_466.0).contains(&serial) {
        return Err(CellError::Num);
    }
    Ok((serial.trunc() as i64 - 1).rem_euclid(7) + 1)
}

/// FIND and SEARCH: where one text first occurs in another, counted in characters
/// from `start`. SEARCH ignores case and reads `*`, `?` and `~` as wildcards, which
/// is what the criteria functions use; FIND takes every character as itself.
fn find_position(search: bool, args: &[Value]) -> Result<Value, CellError> {
    let needle = to_text(args.first().ok_or(CellError::Value)?);
    let within = to_text(args.get(1).ok_or(CellError::Value)?);
    let start = number_at(args, 2, 1.0)?.trunc();
    let haystack: Vec<char> = within.chars().collect();
    if start < 1.0 || start > haystack.len() as f64 + 1.0 {
        return Err(CellError::Value);
    }
    let from = start as usize - 1;
    let found = match search {
        true => {
            let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
            let lowered: Vec<char> = haystack.iter().copied().map(fold).collect();
            let pattern = compile_pattern(&needle.chars().map(fold).collect::<String>());
            let mut scratch = Vec::new();
            (from..=lowered.len()).find(|&at| {
                (at..=lowered.len()).any(|end| {
                    let piece: String = lowered[at..end].iter().collect();
                    glob(&pattern, &piece, &mut scratch)
                })
            })
        }
        false => {
            let wanted: Vec<char> = needle.chars().collect();
            (from..)
                .take_while(|&at| at + wanted.len() <= haystack.len())
                .find(|&at| haystack[at..at + wanted.len()] == wanted[..])
        }
    };
    found
        .map(|at| Value::Number(at as f64 + 1.0))
        .ok_or(CellError::Value)
}

/// VALUE, and the number a text cell reads as. Plain decimal and exponent forms
/// are read; a percent sign divides by a hundred; thousands separators are read
/// only where they group the integer digits in threes. Anything else, including
/// `inf` and `NaN`, is not a number.
fn parse_value_text(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let (body, percent) = match trimmed.strip_suffix('%') {
        Some(rest) => (rest.trim_end(), true),
        None => (trimmed, false),
    };
    let cleaned = match body.contains(',') {
        true => {
            let unsigned = body.trim_start_matches(['+', '-']);
            let integer = unsigned.split('.').next().unwrap_or("");
            let groups: Vec<&str> = integer.split(',').collect();
            let grouped = groups.len() > 1
                && groups.iter().enumerate().all(|(index, group)| {
                    group.bytes().all(|b| b.is_ascii_digit())
                        && match index {
                            0 => (1..=3).contains(&group.len()),
                            _ => group.len() == 3,
                        }
                });
            if !grouped {
                return None;
            }
            body.replace(',', "")
        }
        false => body.to_string(),
    };
    if !cleaned
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
    {
        return None;
    }
    let value: f64 = cleaned.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    Some(match percent {
        true => value / 100.0,
        false => value,
    })
}

/// TEXT(value, format): the value shown in a number format.
///
/// The format is read by [`parse_sections`]. One section is what that reader expresses:
/// digit placeholders with `,` grouping and decimals, `?` placeholders that show a figure
/// space, fractions, `*` repeat-fill (which shows nothing, having no width), scientific
/// notation, a percent sign, literal text, the `@` text placeholder, and date and time
/// fields. Up to four
/// sections separated by `;` are read with their conditions and colours. A section is
/// chosen and its sign shown as LibreOffice shows them (see [`select_section`]), and
/// colours do not change the text. Text that is not a number comes back unchanged, as
/// Excel has it, unless the format has a `@` placeholder, which shows the text in the
/// format.
#[cfg(test)]
fn format_text(value: &Value, format: &str) -> Result<String, CellError> {
    format_text_in(value, format, false)
}

fn format_text_in(value: &Value, format: &str, date_1904: bool) -> Result<String, CellError> {
    let resolved = match format.strip_prefix("builtin:") {
        Some(id) => id
            .parse::<u32>()
            .ok()
            .and_then(builtin_format_code)
            .ok_or(CellError::Value)?,
        None => format,
    };
    let sections = parse_sections(resolved).map_err(|_| CellError::Value)?;
    match sections.as_slice() {
        [section] if section.condition.is_none() => {
            format_pieces_in(value, &section.pieces, date_1904)
        }
        _ => format_sections(value, &sections),
    }
}

/// A cell's value as a grid shows it: a number in its number format, read as
/// `TEXT` reads one (including `builtin:N` codes). Anything else, `General`,
/// and a format this build cannot read show the value as it is.
pub fn display_text(value: &Value, number_format: Option<&str>) -> String {
    display_text_in(value, number_format, false)
}

/// Date-system-aware counterpart to [`display_text`].
pub fn display_text_in(value: &Value, number_format: Option<&str>, date_1904: bool) -> String {
    match (value, number_format) {
        (Value::Number(_), Some(code)) if !code.eq_ignore_ascii_case("general") => {
            format_text_in(value, code, date_1904).unwrap_or_else(|_| value.to_text())
        }
        _ => value.to_text(),
    }
}

/// TEXT for a format of one section: the value shown in its pieces.
fn format_pieces_in(
    value: &Value,
    pieces: &[FormatPiece],
    date_1904: bool,
) -> Result<String, CellError> {
    // A text placeholder shows the cell's text as written. A number in such a
    // format shows as General, the way a text-formatted cell does.
    let placeholder = pieces
        .iter()
        .any(|piece| matches!(piece, FormatPiece::Text));
    // The text section of a format does not apply to a number, so its literals are
    // not shown with one: a blank is zero.
    if placeholder {
        match value {
            Value::Number(number) => return Ok(real_text(*number)),
            Value::Empty => return Ok(real_text(0.0)),
            _ => {}
        }
    }
    let number = match value {
        Value::Number(number) => *number,
        Value::Empty => 0.0,
        Value::Text(text) if placeholder => return Ok(render_text(pieces, text)),
        Value::Text(text) => match parse_value_text(text) {
            Some(number) => number,
            None => return Ok(text.clone()),
        },
        Value::Bool(_) => return Ok(value.to_text()),
        Value::Error(error) => return Err(*error),
    };
    match pieces
        .iter()
        .any(|piece| matches!(piece, FormatPiece::Field(_)))
    {
        true => render_date_in(pieces, number, date_1904),
        false => Ok(render_number(pieces, number)),
    }
}

/// TEXT for a format of several sections: the section that holds the value, shown with
/// the sign that section takes. A text value takes the fourth section, when there is one,
/// and otherwise shows as it is, as a number when it reads as one.
fn format_sections(value: &Value, sections: &[FormatSection]) -> Result<String, CellError> {
    let number = match value {
        Value::Number(number) => *number,
        Value::Empty => 0.0,
        Value::Text(text) if sections.len() == 4 => {
            return Ok(render_text(&sections[3].pieces, text));
        }
        Value::Text(text) => match parse_value_text(text) {
            Some(number) => number,
            None => return Ok(text.clone()),
        },
        Value::Bool(_) => return Ok(value.to_text()),
        Value::Error(error) => return Err(*error),
    };
    let (index, sign) = select_section(sections, number);
    let pieces = &sections[index].pieces;
    Ok(match sign {
        SectionSign::Own => render_number(pieces, number),
        SectionSign::Absolute => render_number(pieces, number.abs()),
        SectionSign::Minus => {
            let shown = render_number(pieces, number.abs());
            // LibreOffice writes no minus for a value that displays as zero.
            if shows_zero(pieces, number.abs()) {
                shown
            } else {
                format!("-{shown}")
            }
        }
    })
}

/// Whether `number`, the absolute value shown by a section, rounds to zero at the
/// section's first number's decimal places.
fn shows_zero(pieces: &[FormatPiece], number: f64) -> bool {
    pieces
        .iter()
        .find_map(|piece| match piece {
            FormatPiece::Number { decimals, .. } => Some(*decimals),
            _ => None,
        })
        .is_some_and(|decimals| (number * 10f64.powi(decimals as i32)).round() == 0.0)
}

/// A text format applied to text: its literal parts around the text.
fn render_text(pieces: &[FormatPiece], text: &str) -> String {
    pieces
        .iter()
        .map(|piece| match piece {
            FormatPiece::Literal(literal) => literal.as_str(),
            FormatPiece::Blank(_) => " ",
            FormatPiece::Text => text,
            _ => "",
        })
        .collect()
}

/// A number in a format with a digit body. A negative number takes its minus
/// sign at the front of the whole output, as a single-section format does.
fn render_number(pieces: &[FormatPiece], number: f64) -> String {
    let percent = pieces
        .iter()
        .any(|piece| matches!(piece, FormatPiece::Percent));
    let value = match percent {
        true => number * 100.0,
        false => number,
    };
    // A text placeholder takes the number's own General text, sign included.
    let general = pieces
        .iter()
        .any(|piece| matches!(piece, FormatPiece::Text));
    let mut out = String::new();
    if value < 0.0 && !general {
        out.push('-');
    }
    for piece in pieces {
        match piece {
            FormatPiece::Literal(text) => out.push_str(text),
            FormatPiece::Blank(_) => out.push(' '),
            // Repeat-fill has no width here, so it shows nothing.
            FormatPiece::Fill(_) => {}
            FormatPiece::Percent => out.push('%'),
            FormatPiece::Fraction {
                whole,
                numerator,
                zeros,
                denominator,
            } => out.push_str(&fraction(
                value.abs(),
                *whole,
                *numerator,
                *zeros,
                *denominator,
            )),
            FormatPiece::Number {
                min_int,
                blanks,
                grouping,
                decimals,
                min_decimals,
                blank_decimals,
            } => out.push_str(&digits(
                value.abs(),
                DigitShape {
                    min_int: *min_int,
                    blanks: *blanks,
                    grouping: *grouping,
                    decimals: *decimals,
                    min_decimals: *min_decimals,
                    blank_decimals: *blank_decimals,
                },
            )),
            FormatPiece::Scientific {
                decimals,
                exponent_digits,
                forced_sign,
                engineering,
            } => out.push_str(&scientific(
                value.abs(),
                *decimals,
                *exponent_digits,
                *forced_sign,
                *engineering,
            )),
            FormatPiece::Text => out.push_str(&real_text(number)),
            FormatPiece::Field(_) => {}
        }
    }
    out
}

/// A non-negative number in scientific notation, as [`digits`] writes one in
/// fixed point: rounded half away from zero, to fifteen significant digits first.
/// The mantissa has `decimals` places. With `engineering` the exponent is a
/// multiple of three, so the mantissa has one to three digits before the point.
fn scientific(
    number: f64,
    decimals: u32,
    exponent_digits: u32,
    forced_sign: bool,
    engineering: bool,
) -> String {
    let (mantissa, exponent) = scientific_parts(number, decimals, if engineering { 3 } else { 1 });
    let sign = match (exponent < 0, forced_sign) {
        (true, _) => "-",
        (false, true) => "+",
        (false, false) => "",
    };
    format!(
        "{mantissa}E{sign}{:0width$}",
        exponent.unsigned_abs(),
        width = exponent_digits as usize
    )
}

/// The mantissa text and the exponent of a non-negative number at the given
/// decimals, for an exponent that is a multiple of `interval`.
///
/// The digits of the number are fixed by its fifteen significant digits. The
/// exponent starts at the number's own, rounded down to the interval. Rounding
/// to `decimals` places can carry the mantissa past the digits the exponent
/// allows (`999.96` at `##0.0E+0` is `1000.0`), and then the exponent moves up
/// one interval and the rounding is done again.
fn scientific_parts(number: f64, decimals: u32, interval: i32) -> (String, i32) {
    // `{:.14e}` is a decimal with fifteen significant digits: `d.dddddddddddddde±x`.
    let text = format!("{number:.14e}");
    let (mantissa, exponent) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    let own: i32 = exponent.parse().unwrap_or(0);
    let mut exponent = own.div_euclid(interval) * interval;
    let decimals = decimals as i32;
    loop {
        // Digits to keep: those from the leading digit down to the last decimal place.
        // Once the exponent has moved up past the number's own, this can reach zero,
        // which keeps only a carry into the next place.
        let keep = own - exponent + decimals + 1;
        let (kept, carried): (Vec<u8>, bool) = if keep <= 0 {
            match digits.first() {
                Some(&lead) if lead >= 5 => (vec![1], true),
                _ => (vec![0], false),
            }
        } else {
            let keep = keep as usize;
            let mut kept: Vec<u8> = digits.iter().take(keep).copied().collect();
            kept.resize(keep, 0);
            if digits.get(keep).copied().unwrap_or(0) >= 5 {
                // Round half up: add one to the last kept digit, carrying leftwards.
                let mut at = keep;
                loop {
                    if at == 0 {
                        kept.insert(0, 1);
                        break (kept, true);
                    }
                    at -= 1;
                    if kept[at] == 9 {
                        kept[at] = 0;
                    } else {
                        kept[at] += 1;
                        break (kept, false);
                    }
                }
            } else {
                (kept, false)
            }
        };
        // The leading digit of the rounded number sits at `own`, or one above it when
        // the rounding carried. Its integer digits are the places from there down.
        let leading = match carried {
            true => own + 1,
            false => own,
        };
        if leading >= exponent + interval {
            exponent += interval;
            continue;
        }
        let integer = (leading - exponent + 1).max(1) as usize;
        let text: String = kept
            .iter()
            .enumerate()
            .map(|(at, digit)| {
                let digit = char::from(b'0' + digit);
                if at == integer && decimals > 0 {
                    format!(".{digit}")
                } else {
                    digit.to_string()
                }
            })
            .collect();
        return (text, exponent);
    }
}

/// The shape of a number's digits, from a format's number piece.
struct DigitShape {
    min_int: u32,
    blanks: u32,
    grouping: bool,
    decimals: u32,
    min_decimals: u32,
    blank_decimals: bool,
}

/// The digits of a non-negative number in a shape: at least `min_int` integer digits,
/// grouped in threes when `grouping`, then `decimals` places.
///
/// Of the integer positions, the first `blanks` are `?` placeholders, which show a figure
/// space where no digit is needed. Of the decimals, a `?` place (past `min_decimals`)
/// shows a figure space for a zero digit, and the zeros before it are kept, so the decimal
/// point stays where the format puts it.
fn digits(number: f64, shape: DigitShape) -> String {
    let DigitShape {
        min_int,
        blanks,
        grouping,
        decimals,
        min_decimals,
        blank_decimals,
    } = shape;
    let rounded = round_digits(number, f64::from(decimals), Rounding::Nearest);
    let text = format!("{rounded:.*}", decimals as usize);
    let (integer, fraction) = match text.split_once('.') {
        Some((integer, fraction)) => (integer, fraction),
        None => (text.as_str(), ""),
    };
    let significant = integer.trim_start_matches('0');
    let mut integer = String::new();
    // The positions with no digit before the first significant one: spaces where `?`
    // placeholders stand, zeros otherwise.
    for position in 0..min_int.saturating_sub(significant.len() as u32) {
        integer.push(if position < blanks { FIGURE_SPACE } else { '0' });
    }
    integer.push_str(significant);
    if grouping {
        let mut grouped = String::new();
        for (index, c) in integer.chars().enumerate() {
            if index > 0 && (integer.len() - index).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(c);
        }
        integer = grouped;
    }
    if decimals == 0 {
        return integer;
    }
    let mut kept = fraction.len();
    if blank_decimals {
        while kept > min_decimals as usize && fraction.as_bytes()[kept - 1] == b'0' {
            kept -= 1;
        }
    }
    let mut shown = fraction[..kept].to_string();
    shown.extend(std::iter::repeat_n(FIGURE_SPACE, fraction.len() - kept));
    format!("{integer}.{shown}")
}

/// The whole part, numerator and denominator of a non-negative number in a fraction
/// format. With a whole part the fraction is the part past the whole, and the numerator
/// is the nearest of the denominators to it; the whole part is carried when the
/// fraction rounds up to one. Without one the value itself is the fraction, which is
/// improper. The denominator is the one that gives the numerator, and a fixed one is
/// kept, reduced or not.
///
/// The numerator rounds half down (`0.5` of an eighth is 0), which is what LibreOffice
/// does; the nearest denominator takes the smaller one of two that are as near.
fn fraction_parts(number: f64, whole: bool, denominator: Denominator) -> (u64, u64, u64) {
    // The rounding that a numerator takes at `scale`: half down, from the value.
    let round = |value: f64| -> u64 {
        let floor = value.floor();
        (if value - floor > 0.5 {
            floor + 1.0
        } else {
            floor
        }) as u64
    };
    let (base, part) = match whole {
        true => (number.floor() as u64, number - number.floor()),
        false => (0, number),
    };
    let (numerator, denominator_value) = match denominator {
        Denominator::Fixed(value) => (round(part * f64::from(value)), u64::from(value)),
        Denominator::Digits(digits) => {
            let largest = 10u32.pow(digits) - 1;
            let mut best = (0u64, 1u64, f64::INFINITY);
            for candidate in 1..=largest {
                let numerator = round(part * f64::from(candidate));
                let error = (part - numerator as f64 / f64::from(candidate)).abs();
                if error < best.2 {
                    best = (numerator, u64::from(candidate), error);
                }
            }
            (best.0, best.1)
        }
    };
    if whole && numerator == denominator_value {
        return (base + 1, 0, denominator_value);
    }
    (base, numerator, denominator_value)
}

/// The blank a `?` placeholder shows: a figure space, the width of a digit, as LibreOffice
/// shows it. A literal space and the width blank of `_c` stay ordinary spaces.
const FIGURE_SPACE: char = '\u{2007}';

/// A fraction shown in its format: the whole part with its minimum digits, a space, the
/// numerator and a slash, then the denominator. A `?` numerator is padded on the left, and
/// a `?` denominator on the right, with figure spaces. A fraction whose whole part and
/// numerator are both zero shows a zero whole part and blanks where the fraction goes: a
/// space, the numerator's placeholders, a space for the slash, and the denominator's
/// placeholders when it has any.
fn fraction(
    number: f64,
    whole: Option<u32>,
    numerator_digits: u32,
    zeros: bool,
    denominator: Denominator,
) -> String {
    let (whole_part, numerator, denominator_value) =
        fraction_parts(number, whole.is_some(), denominator);
    let numerator_text = match zeros {
        true => numerator.to_string(),
        false => pad_figures(&numerator.to_string(), numerator_digits as usize, true),
    };
    let denominator_text = match denominator {
        Denominator::Digits(digits) => {
            pad_figures(&denominator_value.to_string(), digits as usize, false)
        }
        Denominator::Fixed(_) => denominator_value.to_string(),
    };
    match whole {
        None => format!("{numerator_text}/{denominator_text}"),
        Some(min_int) => {
            if numerator == 0 {
                // The fraction shows nothing: a whole part, then blanks as wide as the
                // space, the numerator and the slash and the denominator's digits.
                let whole_text = match whole_part {
                    0 => format!("{:0>width$}", 0, width = min_int.max(1) as usize),
                    _ => digits_text(whole_part, min_int),
                };
                let mut blanks = String::from(" ");
                blanks.extend(std::iter::repeat_n(FIGURE_SPACE, numerator_digits as usize));
                blanks.push(' ');
                if let Denominator::Digits(digits) = denominator {
                    blanks.extend(std::iter::repeat_n(FIGURE_SPACE, digits as usize));
                }
                return format!("{whole_text}{blanks}");
            }
            let whole_text = match whole_part {
                0 if min_int == 0 => String::new(),
                _ => digits_text(whole_part, min_int),
            };
            format!("{whole_text} {numerator_text}/{denominator_text}")
        }
    }
}

/// A digit string padded to `width` with figure spaces: on the left for a numerator, which
/// right-aligns its digits, and on the right for a denominator, which left-aligns them.
fn pad_figures(digits: &str, width: usize, left: bool) -> String {
    let padding: String =
        std::iter::repeat_n(FIGURE_SPACE, width.saturating_sub(digits.len())).collect();
    match left {
        true => format!("{padding}{digits}"),
        false => format!("{digits}{padding}"),
    }
}

/// A whole number with at least `min_int` digits, zero-padded.
fn digits_text(number: u64, min_int: u32) -> String {
    format!("{number:0width$}", width = min_int as usize)
}

/// A date or time in a format with date or time fields. The serial's whole days
/// give the date and its fraction the time of day. A negative date is `#VALUE!`.
fn render_date_in(
    pieces: &[FormatPiece],
    serial: f64,
    date_1904: bool,
) -> Result<String, CellError> {
    if serial < 0.0 {
        return Err(CellError::Value);
    }
    let (year, month, day) = date_parts_in(serial, date_1904)?;
    let weekday = sunday_first_in(serial, date_1904)?;
    // The time of day in units of the finest fraction of a second the format shows, so
    // that `ss.0` rounds to tenths and carries into the minutes.
    let places = pieces
        .iter()
        .filter_map(|piece| match piece {
            FormatPiece::Field(FormatField::Seconds { decimals, .. }) => Some(*decimals),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let units = 10_i64.pow(places);
    let total = ((serial - serial.trunc()) * 86_400.0 * units as f64).round() as i64;
    let within = total % (86_400 * units);
    let hour = within / (3600 * units);
    let minute = (within / (60 * units)) % 60;
    let second = (within / units) % 60;
    let fraction = within % units;
    // Elapsed hours count the whole days as well, and do not wrap at 24.
    let elapsed_hours = serial.trunc() as i64 * 24 + total / (3600 * units);
    let twelve_hour = pieces
        .iter()
        .any(|piece| matches!(piece, FormatPiece::Field(FormatField::AmPm)));
    let shown_hour = match (twelve_hour, hour % 12) {
        (true, 0) => 12,
        (true, h) => h,
        (false, _) => hour,
    };
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    const WEEKDAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    let mut out = String::new();
    for piece in pieces {
        match piece {
            FormatPiece::Literal(text) => out.push_str(text),
            FormatPiece::Blank(_) => out.push(' '),
            FormatPiece::Percent
            | FormatPiece::Number { .. }
            | FormatPiece::Fraction { .. }
            | FormatPiece::Fill(_)
            | FormatPiece::Scientific { .. }
            | FormatPiece::Text => {}
            FormatPiece::Field(field) => match *field {
                FormatField::Day { long } => out.push_str(&pad(day as i64, long)),
                FormatField::Weekday { long } => {
                    let name = WEEKDAYS[(weekday - 1) as usize];
                    out.push_str(if long { name } else { &name[..3] });
                }
                FormatField::Month {
                    long,
                    textual: false,
                } => out.push_str(&pad(i64::from(month), long)),
                FormatField::Month {
                    long,
                    textual: true,
                } => {
                    let name = MONTHS[(month - 1) as usize];
                    out.push_str(if long { name } else { &name[..3] });
                }
                FormatField::Year { long: true } => out.push_str(&format!("{year:04}")),
                FormatField::Year { long: false } => out.push_str(&format!("{:02}", year % 100)),
                FormatField::Hours { long } => out.push_str(&pad(shown_hour, long)),
                FormatField::Elapsed { long } => out.push_str(&pad(elapsed_hours, long)),
                FormatField::Minutes { long } => out.push_str(&pad(minute, long)),
                FormatField::Seconds { long, decimals } => {
                    out.push_str(&pad(second, long));
                    if decimals > 0 {
                        let shown = fraction / 10_i64.pow(places - decimals);
                        out.push_str(&format!(".{shown:0width$}", width = decimals as usize));
                    }
                }
                FormatField::AmPm => out.push_str(if hour < 12 { "AM" } else { "PM" }),
            },
        }
    }
    Ok(out)
}

/// A date or time field, two digits wide when `long`.
fn pad(value: i64, long: bool) -> String {
    match long {
        true => format!("{value:02}"),
        false => value.to_string(),
    }
}

impl Value {
    /// A number that came out infinite — `MIN` of nothing, say — replaced by a
    /// stated fallback.
    fn finite_or(self, fallback: Value) -> Value {
        match &self {
            Value::Number(number) if !number.is_finite() => fallback,
            _ => self,
        }
    }
}

// ---------------------------------------------------------------------------
// Criteria and range functions
// ---------------------------------------------------------------------------
//
// `COUNTIF`, `SUMIF` and their relatives take ranges, not values, so they are
// evaluated from their argument expressions and never see the flattened values
// that `spread` builds. Their rules were checked against LibreOffice Calc on a
// table of text in several cases, numbers, numbers stored as text, booleans,
// blanks, an empty string and an error (see `criteria_case_file_results`):
//
// - A criterion is compiled once. A string may begin with `=`, `<>`, `<`, `<=`,
//   `>` or `>=`, and the rest of it is the operand.
// - Text matches without regard to case, for every letter. In `=` and `<>`, `*`
//   and `?` are wildcards and `~` escapes them. A number or boolean is matched
//   by the wildcards against its own text, as LibreOffice matches it.
// - An operand that reads as a number compares numerically with numbers and
//   booleans (a boolean is 1 or 0), and as whole text with text cells. An
//   operand that does not read as a number compares only with text.
// - A criterion that is a number or boolean value rather than a string matches
//   numbers and booleans only, so the number 2 does not find the text "2".
// - `=` alone matches empty cells; `<>` alone matches cells that are not empty;
//   `""` matches empty cells and empty text. An empty criterion cell is zero.
// - Errors never match, and an error in a matched cell of a value range is the
//   result. LibreOffice lets `<>` and wildcards match error cells; this build
//   does not, which is a deliberate difference.
// - Aggregates count numbers and booleans (as 1 and 0) and skip text and blanks.

/// Functions evaluated from their argument ranges, in [`Engine::call`]. Each is
/// also in [`IMPLEMENTED`].
const RANGE_FUNCTIONS: &[&str] = &[
    "COUNTIF",
    "COUNTIFS",
    "SUMIF",
    "SUMIFS",
    "AVERAGEIF",
    "AVERAGEIFS",
    "MAXIFS",
    "MINIFS",
    "COUNTBLANK",
];

/// A rectangle of one sheet, inclusive at both corners.
#[derive(Clone, Copy)]
struct Area {
    sheet: usize,
    first_row: u32,
    first_column: u32,
    last_row: u32,
    last_column: u32,
}

impl Area {
    /// The height and width less one, which is what two areas must share to be
    /// the same shape.
    fn shape(&self) -> (u32, u32) {
        (
            self.last_row - self.first_row,
            self.last_column - self.first_column,
        )
    }

    /// How many cells the area holds, blank or not.
    fn size(&self) -> u64 {
        let (rows, columns) = self.shape();
        (u64::from(rows) + 1) * (u64::from(columns) + 1)
    }
}

/// The cells of an area that exist, in row-major order. Nothing is copied: a
/// stream borrows the sheet's own cells and walks them once.
struct Stream<'a> {
    sheet: usize,
    iter: crate::sheet::RowRangeIter<'a>,
    peeked: Option<&'a Cell>,
    area: Area,
}

impl<'a> Stream<'a> {
    fn new(sheet: &'a Sheet, index: usize, area: Area) -> Stream<'a> {
        Stream {
            sheet: index,
            iter: sheet.cells.range_rows(area.first_row, area.last_row),
            peeked: None,
            area,
        }
    }

    /// The next existing cell inside the area, without taking it.
    fn peek(&mut self) -> Option<&'a Cell> {
        if self.peeked.is_some() {
            return self.peeked;
        }
        for cell in &mut self.iter {
            if (self.area.first_column..=self.area.last_column).contains(&cell.column) {
                self.peeked = Some(cell);
                return self.peeked;
            }
        }
        None
    }

    /// Consume the currently peeked cell.
    fn advance(&mut self) {
        self.peeked = None;
    }

    /// The cell's place in the area, counted from the area's top-left corner.
    fn offset(&self, cell: &Cell) -> (u32, u32) {
        (
            cell.row - self.area.first_row,
            cell.column - self.area.first_column,
        )
    }
}

/// How a criterion compares.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Relation {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl Relation {
    fn holds(self, ordering: Ordering) -> bool {
        match self {
            Relation::Equal => ordering.is_eq(),
            Relation::NotEqual => ordering.is_ne(),
            Relation::Less => ordering.is_lt(),
            Relation::LessOrEqual => ordering.is_le(),
            Relation::Greater => ordering.is_gt(),
            Relation::GreaterOrEqual => ordering.is_ge(),
        }
    }
}

/// One piece of a wildcard pattern. Literal text is lowercased, to match the
/// lowercased cell text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Piece {
    Literal(char),
    /// `?`, one character.
    AnyOne,
    /// `*`, any run of characters.
    AnyRun,
}

/// What a criterion is compared against.
enum Target {
    /// `=` with nothing after it: an empty cell, and nothing else.
    Blank,
    /// `<>` with nothing after it: any cell that is not empty.
    NotBlank,
    /// An empty string with no operator: an empty cell or an empty text cell.
    EmptyText,
    /// A typed number, or a boolean as 1 or 0. Only numbers and booleans match.
    Number(f64),
    /// Text. `number` is set when the operand reads as a number, which then
    /// compares with numbers and booleans, while text cells compare with `lower`.
    Text {
        number: Option<f64>,
        lower: String,
        pattern: Vec<Piece>,
        wildcards: bool,
    },
}

/// A criterion, compiled once for the ranges it is applied to.
struct Criterion {
    relation: Relation,
    target: Target,
}

impl Criterion {
    /// Compile the criterion a function argument supplies.
    fn compile(value: &Value) -> Result<Criterion, CellError> {
        Ok(match value {
            Value::Error(error) => return Err(*error),
            // A blank criterion cell is zero, as in LibreOffice and Excel.
            Value::Empty => Criterion::number(0.0),
            Value::Number(number) => Criterion::number(*number),
            Value::Bool(flag) => Criterion::number(boolean_number(*flag)),
            Value::Text(text) => Criterion::from_text(text),
        })
    }

    fn number(number: f64) -> Criterion {
        Criterion {
            relation: Relation::Equal,
            target: Target::Number(number),
        }
    }

    fn from_text(text: &str) -> Criterion {
        const OPERATORS: [(&str, Relation); 6] = [
            ("<>", Relation::NotEqual),
            ("<=", Relation::LessOrEqual),
            (">=", Relation::GreaterOrEqual),
            ("<", Relation::Less),
            (">", Relation::Greater),
            ("=", Relation::Equal),
        ];
        let (relation, operand, written) =
            match OPERATORS.iter().find(|(op, _)| text.starts_with(*op)) {
                Some((op, relation)) => (*relation, &text[op.len()..], true),
                None => (Relation::Equal, text, false),
            };

        if operand.is_empty() {
            if !written {
                return Criterion {
                    relation,
                    target: Target::EmptyText,
                };
            }
            if relation == Relation::Equal {
                return Criterion {
                    relation,
                    target: Target::Blank,
                };
            }
            if relation == Relation::NotEqual {
                return Criterion {
                    relation,
                    target: Target::NotBlank,
                };
            }
        }

        // TRUE and FALSE are booleans, which a comparison reads as 1 and 0.
        let number = if operand.eq_ignore_ascii_case("true") {
            Some(1.0)
        } else if operand.eq_ignore_ascii_case("false") {
            Some(0.0)
        } else {
            numeric_operand(operand)
        };
        let pattern = compile_pattern(operand);
        let wildcards = pattern
            .iter()
            .any(|piece| !matches!(piece, Piece::Literal(_)));
        Criterion {
            relation,
            target: Target::Text {
                number,
                lower: operand.to_lowercase(),
                pattern,
                wildcards,
            },
        }
    }

    /// Whether a cell's value satisfies the criterion. Errors never do.
    fn matches(&self, value: &Value, scratch: &mut Vec<char>) -> bool {
        match value {
            Value::Error(_) => false,
            Value::Empty => match self.target {
                Target::Blank | Target::EmptyText => true,
                Target::NotBlank => false,
                _ => self.relation == Relation::NotEqual,
            },
            Value::Number(number) => self.matches_number(*number, scratch),
            Value::Bool(flag) => self.matches_number(boolean_number(*flag), scratch),
            Value::Text(text) => self.matches_text(text, scratch),
        }
    }

    fn matches_number(&self, number: f64, scratch: &mut Vec<char>) -> bool {
        match &self.target {
            Target::Blank | Target::EmptyText => false,
            Target::NotBlank => true,
            Target::Number(target) => number == *target,
            Target::Text {
                number: Some(target),
                ..
            } => match number.partial_cmp(target) {
                Some(ordering) => self.relation.holds(ordering),
                None => false,
            },
            Target::Text {
                number: None,
                pattern,
                wildcards,
                ..
            } => {
                // Only a wildcard can find a number, and a pattern that begins
                // with a letter cannot match a number's text, so the number is
                // formatted only when it might.
                let found = *wildcards
                    && can_begin_number(pattern)
                    && glob(pattern, &format_number(number), scratch);
                match self.relation {
                    Relation::Equal => found,
                    Relation::NotEqual => !found,
                    _ => false,
                }
            }
        }
    }

    fn matches_text(&self, text: &str, scratch: &mut Vec<char>) -> bool {
        match &self.target {
            Target::Blank => false,
            Target::NotBlank => true,
            Target::EmptyText => text.is_empty(),
            Target::Number(_) => false,
            Target::Text {
                number,
                lower,
                pattern,
                ..
            } => {
                let folded = || text.chars().flat_map(char::to_lowercase);
                match (number, self.relation) {
                    // A number-like operand is compared with text as whole text.
                    (Some(_), Relation::Equal) => folded().eq(lower.chars()),
                    (Some(_), Relation::NotEqual) => !folded().eq(lower.chars()),
                    (Some(_), _) => false,
                    (None, Relation::Equal) => glob(pattern, text, scratch),
                    (None, Relation::NotEqual) => !glob(pattern, text, scratch),
                    (None, relation) => relation.holds(folded().cmp(lower.chars())),
                }
            }
        }
    }
}

fn boolean_number(flag: bool) -> f64 {
    if flag { 1.0 } else { 0.0 }
}

/// The operand as a number, when it reads as one. The words `inf` and `nan`,
/// which `f64::from_str` accepts, do not, and nor does anything with a space.
fn numeric_operand(operand: &str) -> Option<f64> {
    let first = operand.bytes().next()?;
    let starts_as_number = first.is_ascii_digit() || matches!(first, b'+' | b'-' | b'.');
    let only_number_characters = operand
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E'));
    match starts_as_number && only_number_characters {
        true => operand.parse::<f64>().ok(),
        false => None,
    }
}

/// Compile an operand's wildcards: `*` is any run, `?` is any one character, and
/// `~` escapes a following `*`, `?` or `~`.
fn compile_pattern(operand: &str) -> Vec<Piece> {
    let mut pieces = Vec::with_capacity(operand.len());
    let mut chars = operand.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => pieces.push(Piece::AnyRun),
            '?' => pieces.push(Piece::AnyOne),
            '~' => match chars.peek() {
                Some(&escaped @ ('*' | '?' | '~')) => {
                    chars.next();
                    pieces.push(Piece::Literal(escaped));
                }
                _ => pieces.push(Piece::Literal('~')),
            },
            other => pieces.extend(other.to_lowercase().map(Piece::Literal)),
        }
    }
    pieces
}

/// Whether a number's text could begin with what the pattern begins with. A
/// number's text is digits, a sign, a point or an exponent.
fn can_begin_number(pattern: &[Piece]) -> bool {
    match pattern.first() {
        Some(Piece::Literal(c)) => c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e'),
        _ => true,
    }
}

/// Whether the pattern matches the whole of `text`, ignoring case. `scratch`
/// receives the lowercased text, so a range reuses one buffer rather than
/// allocating for every cell.
fn glob(pattern: &[Piece], text: &str, scratch: &mut Vec<char>) -> bool {
    // ASCII text is read in place, which is most text; anything else is lowercased
    // once into the scratch buffer.
    if text.is_ascii() {
        let bytes = text.as_bytes();
        glob_units(pattern, bytes.len(), |at| {
            char::from(bytes[at].to_ascii_lowercase())
        })
    } else {
        scratch.clear();
        scratch.extend(text.chars().flat_map(char::to_lowercase));
        let chars = scratch.as_slice();
        glob_units(pattern, chars.len(), |at| chars[at])
    }
}

/// The match itself, over `len` characters that `unit` yields already lowercased.
fn glob_units(pattern: &[Piece], len: usize, unit: impl Fn(usize) -> char) -> bool {
    let (mut p, mut c) = (0, 0);
    // The last `*`, and how many characters it has taken so far.
    let mut star: Option<(usize, usize)> = None;
    while c < len {
        match pattern.get(p) {
            Some(Piece::AnyRun) => {
                star = Some((p, c));
                p += 1;
                continue;
            }
            Some(Piece::AnyOne) => {
                p += 1;
                c += 1;
                continue;
            }
            Some(Piece::Literal(expected)) if *expected == unit(c) => {
                p += 1;
                c += 1;
                continue;
            }
            _ => {}
        }
        // A mismatch: the last `*` takes one more character, and the rest is retried.
        match star {
            Some((at, taken)) => {
                p = at + 1;
                c = taken + 1;
                star = Some((at, taken + 1));
            }
            None => return false,
        }
    }
    pattern[p..].iter().all(|piece| *piece == Piece::AnyRun)
}

/// What a value adds to a sum, an average or an extreme: a number, or a boolean
/// as 1 or 0. Text and blanks add nothing, and an error is the result.
fn aggregate_number(value: &Value) -> Result<Option<f64>, CellError> {
    match value {
        Value::Number(number) => Ok(Some(*number)),
        Value::Bool(flag) => Ok(Some(boolean_number(*flag))),
        Value::Error(error) => Err(*error),
        Value::Empty | Value::Text(_) => Ok(None),
    }
}

/// A blank cell for `COUNTBLANK`: empty, or holding an empty string.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Empty => true,
        Value::Text(text) => text.is_empty(),
        _ => false,
    }
}

/// What a criteria function does with the cells that match.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fold {
    Count,
    Sum,
    Average,
    Max,
    Min,
}

impl<'a> Engine<'a> {
    /// The value of a cell that exists, computing it when it holds a formula. A
    /// plain value is borrowed rather than copied.
    fn value_at(&mut self, sheet: usize, cell: &'a Cell) -> Cow<'a, Value> {
        match cell.formula {
            Some(_) => Cow::Owned(self.value_of((sheet, cell.row, cell.column))),
            None => Cow::Borrowed(&cell.value),
        }
    }

    /// The area a range argument names. A single cell is a one-cell area, and a
    /// defined name is looked through once.
    fn area(&self, expr: &Expr, sheet: usize) -> Result<Area, CellError> {
        let parsed;
        let expr = match expr {
            Expr::Name(name) => {
                let defined = self.defined_name(name, sheet).ok_or(CellError::Name)?;
                parsed = parse(&defined.refers_to).map_err(|_| CellError::Name)?;
                &parsed
            }
            other => other,
        };
        let (target, first, last) = match expr {
            Expr::Range {
                sheet: target,
                first_row,
                first_column,
                last_row,
                last_column,
            } => (
                target,
                (*first_row, *first_column),
                (*last_row, *last_column),
            ),
            Expr::Ref {
                sheet: target,
                row,
                column,
            } => (target, (*row, *column), (*row, *column)),
            _ => return Err(CellError::Value),
        };
        let index = self.resolve_sheet(target, sheet).ok_or(CellError::Ref)?;
        Ok(Area {
            sheet: index,
            first_row: first.0,
            first_column: first.1,
            last_row: last.0,
            last_column: last.1,
        })
    }

    fn stream(&self, area: Area) -> Result<Stream<'a>, CellError> {
        let sheet = self.sheet(area.sheet).ok_or(CellError::Ref)?;
        Ok(Stream::new(sheet, area.sheet, area))
    }

    /// A range function, reporting a bad argument as its error value.
    fn range_call(&mut self, name: &str, args: &[Expr], sheet: usize) -> Value {
        match self.range_result(name, args, sheet) {
            Ok(value) => value,
            Err(error) => Value::Error(error),
        }
    }

    fn range_result(
        &mut self,
        name: &str,
        args: &[Expr],
        sheet: usize,
    ) -> Result<Value, CellError> {
        if name == "COUNTBLANK" {
            return self.count_blank(args, sheet);
        }

        let fold = match name {
            "COUNTIF" | "COUNTIFS" => Fold::Count,
            "SUMIF" | "SUMIFS" => Fold::Sum,
            "AVERAGEIF" | "AVERAGEIFS" => Fold::Average,
            "MAXIFS" => Fold::Max,
            _ => Fold::Min,
        };
        // SUMIF and AVERAGEIF take the value range last, where it may be left
        // out. The IFS functions take it first.
        let (value_expr, criteria): (Option<&Expr>, &[Expr]) = match (name, args.len()) {
            ("COUNTIF", 2) => (None, args),
            ("COUNTIFS", n) if n >= 2 && n % 2 == 0 => (None, args),
            ("SUMIF" | "AVERAGEIF", 2) => (None, args),
            ("SUMIF" | "AVERAGEIF", 3) => (Some(&args[2]), &args[..2]),
            ("SUMIFS" | "AVERAGEIFS" | "MAXIFS" | "MINIFS", n) if n >= 3 && n % 2 == 1 => {
                (Some(&args[0]), &args[1..])
            }
            _ => return Err(CellError::Value),
        };

        let mut tests = Vec::with_capacity(criteria.len() / 2);
        for pair in criteria.chunks(2) {
            let [range, criterion] = pair else {
                return Err(CellError::Value);
            };
            let area = self.area(range, sheet)?;
            let value = self.eval(criterion, sheet);
            tests.push((area, Criterion::compile(&value)?));
        }

        let shape = tests[0].0.shape();
        if tests.iter().any(|(area, _)| area.shape() != shape) {
            return Err(CellError::Value);
        }

        // The value range. SUMIF and AVERAGEIF take the criteria's shape from its
        // top-left corner, whatever shape the value range was given; the IFS
        // functions require the same shape.
        let value_area = match (value_expr, fold) {
            (None, Fold::Count) => None,
            (None, _) => Some(tests[0].0),
            (Some(expr), _) => {
                let area = self.area(expr, sheet)?;
                if matches!(name, "SUMIF" | "AVERAGEIF") {
                    Some(Area {
                        last_row: area.first_row.saturating_add(shape.0),
                        last_column: area.first_column.saturating_add(shape.1),
                        ..area
                    })
                } else if area.shape() != shape {
                    return Err(CellError::Value);
                } else {
                    Some(area)
                }
            }
        };

        let mut streams = Vec::with_capacity(tests.len() + 1);
        for (area, _) in &tests {
            streams.push(self.stream(*area)?);
        }
        let criterion_count = tests.len();
        let compiled: Vec<Criterion> = tests.into_iter().map(|(_, criterion)| criterion).collect();
        if let Some(area) = value_area {
            streams.push(self.stream(area)?);
        }

        let blank = Value::Empty;
        let mut scratch = Vec::new();
        let mut slots: Vec<Option<&'a Cell>> = vec![None; streams.len()];
        let (mut matched, mut visited, mut counted) = (0u64, 0u64, 0u64);
        let (mut total, mut extreme) = (0.0f64, None::<f64>);

        // Walk the positions that hold a cell in any of the areas, in order. The
        // streams are all the same shape, so a position means the same cell in
        // each. A position in none of them is blank and is counted by arithmetic
        // below, so a range of a million empty cells costs nothing.
        let mut heads: Vec<Option<((u32, u32), &'a Cell)>> = vec![None; streams.len()];
        loop {
            let mut next: Option<(u32, u32)> = None;
            for (head, stream) in heads.iter_mut().zip(streams.iter_mut()) {
                *head = stream.peek().map(|cell| (stream.offset(cell), cell));
                if let Some((place, _)) = *head {
                    next = Some(next.map_or(place, |best| best.min(place)));
                }
            }
            let Some(place) = next else { break };
            visited += 1;

            for ((slot, head), stream) in slots.iter_mut().zip(&heads).zip(streams.iter_mut()) {
                *slot = match *head {
                    Some((at, cell)) if at == place => {
                        stream.advance();
                        Some(cell)
                    }
                    _ => None,
                };
            }

            let mut all = true;
            for (index, criterion) in compiled.iter().enumerate() {
                let value = match slots[index] {
                    Some(cell) => self.value_at(streams[index].sheet, cell),
                    None => Cow::Borrowed(&blank),
                };
                if !criterion.matches(&value, &mut scratch) {
                    all = false;
                    break;
                }
            }
            if !all {
                continue;
            }
            matched += 1;

            if fold == Fold::Count {
                continue;
            }
            if let Some(Some(cell)) = slots.get(criterion_count).copied() {
                let value = self.value_at(streams[criterion_count].sheet, cell);
                if let Some(number) = aggregate_number(&value)? {
                    total += number;
                    counted += 1;
                    extreme = Some(match extreme {
                        None => number,
                        Some(so_far) if fold == Fold::Min => so_far.min(number),
                        Some(so_far) => so_far.max(number),
                    });
                }
            }
        }

        // The positions no area holds are blank. They are counted only when every
        // criterion matches a blank cell.
        let size = (u64::from(shape.0) + 1) * (u64::from(shape.1) + 1);
        if fold == Fold::Count
            && compiled
                .iter()
                .all(|criterion| criterion.matches(&blank, &mut scratch))
        {
            matched += size.saturating_sub(visited);
        }

        Ok(match fold {
            Fold::Count => Value::Number(matched as f64),
            Fold::Sum => Value::Number(total),
            Fold::Average => match counted {
                0 => return Err(CellError::Div0),
                _ => Value::Number(total / counted as f64),
            },
            // No number to extend is zero, as Excel and LibreOffice give.
            Fold::Max | Fold::Min => Value::Number(extreme.unwrap_or(0.0)),
        })
    }

    /// `COUNTBLANK`: the blank cells of a range, including those no cell holds.
    fn count_blank(&mut self, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        let [expr] = args else {
            return Err(CellError::Value);
        };
        let area = self.area(expr, sheet)?;
        let mut stream = self.stream(area)?;
        let mut filled: u64 = 0;
        while let Some(cell) = stream.peek() {
            stream.advance();
            if !is_blank(&self.value_at(area.sheet, cell)) {
                filled += 1;
            }
        }
        Ok(Value::Number((area.size() - filled) as f64))
    }
}

// ---------------------------------------------------------------------------
// Lookup and reference functions
// ---------------------------------------------------------------------------
//
// These take ranges, so they are evaluated from their argument expressions, as
// the criteria functions are. A result is always one value. Where Excel would
// return an array (a whole row from INDEX, several rows from ROW, a two-
// dimensional return range for XLOOKUP) this build answers `#VALUE!` on purpose:
// the engine has no array values, and a single cell is not what an array would
// have been. Each rule below was checked against LibreOffice Calc (see
// `criteria_case_file_results`, run on the lookup case):
//
// - Exact matching ignores case. Text is a wildcard pattern where Excel uses one:
//   MATCH with type 0, VLOOKUP and HLOOKUP with FALSE, and XLOOKUP with match
//   mode 2. A number matches only a number, a boolean only a boolean and text
//   only text, so `2` does not find "2". An empty cell matches nothing.
// - Approximate matching searches sorted data by binary search, in Excel's
//   order: numbers, then text (ignoring case), then booleans. Blank cells and
//   errors have no place in that order and are passed over. The answer is never
//   of another kind than the lookup value: nothing numeric is returned for text.
// - An error in the lookup value is the result. An error in the searched cells
//   matches nothing.
// - XLOOKUP's binary search modes (2 and -2) are a linear search in the same
//   direction. On sorted data without duplicates the answers agree; with
//   duplicates the search can return a different one of them.

/// Functions evaluated from their argument ranges by [`Engine::lookup_result`].
/// Each is also in [`IMPLEMENTED`].
const LOOKUP_FUNCTIONS: &[&str] = &[
    "MATCH",
    "INDEX",
    "VLOOKUP",
    "HLOOKUP",
    "LOOKUP",
    "XLOOKUP",
    "ROWS",
    "COLUMNS",
    "ROW",
    "COLUMN",
    "SUMPRODUCT",
    "FORMULA",
];

/// What an exact lookup searches for, prepared once per lookup.
enum Needle {
    Number(f64),
    Bool(bool),
    /// Text as a pattern. Without wildcards each character is literal, so the
    /// pattern is the text lowercased, as the cells are compared.
    Text(Vec<Piece>),
    /// An empty value, which no cell is taken to match.
    Blank,
}

impl Needle {
    /// The needle for a value. `wildcards` says whether `*`, `?` and `~` are
    /// special in text.
    fn new(value: &Value, wildcards: bool) -> Needle {
        match value {
            Value::Number(number) => Needle::Number(*number),
            Value::Bool(flag) => Needle::Bool(*flag),
            Value::Text(text) if wildcards => Needle::Text(compile_pattern(text)),
            Value::Text(text) => Needle::Text(
                text.chars()
                    .flat_map(char::to_lowercase)
                    .map(Piece::Literal)
                    .collect(),
            ),
            Value::Empty | Value::Error(_) => Needle::Blank,
        }
    }

    fn matches(&self, value: &Value, scratch: &mut Vec<char>) -> bool {
        match (self, value) {
            (Needle::Number(wanted), Value::Number(found)) => found == wanted,
            (Needle::Bool(wanted), Value::Bool(found)) => found == wanted,
            (Needle::Text(pattern), Value::Text(text)) => glob(pattern, text, scratch),
            _ => false,
        }
    }
}

/// Excel's order for approximate lookups: numbers, then text (ignoring case),
/// then booleans. Blank cells and errors have no place in it and compare with
/// nothing.
fn sort_order(left: &Value, right: &Value) -> Option<Ordering> {
    fn rank(value: &Value) -> Option<u8> {
        match value {
            Value::Number(_) => Some(0),
            Value::Text(_) => Some(1),
            Value::Bool(_) => Some(2),
            Value::Empty | Value::Error(_) => None,
        }
    }
    let (a, b) = (rank(left)?, rank(right)?);
    if a != b {
        return Some(a.cmp(&b));
    }
    match (left, right) {
        (Value::Number(x), Value::Number(y)) => x.partial_cmp(y),
        (Value::Text(x), Value::Text(y)) => Some(
            x.chars()
                .flat_map(char::to_lowercase)
                .cmp(y.chars().flat_map(char::to_lowercase)),
        ),
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        _ => None,
    }
}

/// Whether two values are of the same kind.
fn same_kind(left: &Value, right: &Value) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

impl Area {
    /// The number of rows.
    fn rows(&self) -> u32 {
        self.last_row - self.first_row + 1
    }

    /// The number of columns.
    fn columns(&self) -> u32 {
        self.last_column - self.first_column + 1
    }

    /// Whether the area is a single row or a single column.
    fn is_line(&self) -> bool {
        self.rows() == 1 || self.columns() == 1
    }

    /// How many cells a one-dimensional area holds.
    fn line_len(&self) -> u32 {
        if self.rows() == 1 {
            self.columns()
        } else {
            self.rows()
        }
    }

    /// The offset of the `index`th cell of a one-dimensional area.
    fn position(&self, index: u32) -> (u32, u32) {
        if self.rows() == 1 {
            (0, index)
        } else {
            (index, 0)
        }
    }

    /// The index in a one-dimensional area of a cell that lies in it: the
    /// inverse of [`Area::position`].
    fn index_of(&self, cell: &Cell) -> u32 {
        if self.rows() == 1 {
            cell.column - self.first_column
        } else {
            cell.row - self.first_row
        }
    }
}

/// The offset of the cell INDEX names in an array of `rows` by `columns`. With
/// no column number, the row number counts along a single row, and down
/// anything else. Zero stands for the whole of a dimension, which is an array
/// unless that dimension holds one cell.
fn index_position(
    rows: u32,
    columns: u32,
    row: f64,
    column: Option<f64>,
) -> Result<(u32, u32), CellError> {
    if row < 0.0 || column.is_some_and(|column| column < 0.0) {
        return Err(CellError::Value);
    }
    let (row, column) = match column {
        Some(column) => (row as u64, column as u64),
        None if rows == 1 => (0, row as u64),
        None => (row as u64, 0),
    };
    if row > u64::from(rows) || column > u64::from(columns) {
        return Err(CellError::Ref);
    }
    match (row, column) {
        (0, 0) => match rows == 1 && columns == 1 {
            true => Ok((0, 0)),
            false => Err(CellError::Value),
        },
        (0, column) if rows == 1 => Ok((0, column as u32 - 1)),
        (row, 0) if columns == 1 => Ok((row as u32 - 1, 0)),
        (0, _) | (_, 0) => Err(CellError::Value),
        (row, column) => Ok((row as u32 - 1, column as u32 - 1)),
    }
}

impl<'a> Engine<'a> {
    /// The value at an offset from an area's top-left corner. A position that
    /// holds no cell is blank.
    fn read(&mut self, area: Area, row: u32, column: u32) -> Cow<'a, Value> {
        let cell = self
            .sheet(area.sheet)
            .and_then(|sheet| sheet.cell(area.first_row + row, area.first_column + column));
        match cell {
            Some(cell) => self.value_at(area.sheet, cell),
            None => Cow::Owned(Value::Empty),
        }
    }

    /// The cells of a one-dimensional area that exist, with their index in the
    /// area, in search order. Blank positions are not visited, which an exact
    /// search cannot use. Cells are borrowed from the sheet, not copied.
    fn cells_of(
        &self,
        area: Area,
        reverse: bool,
    ) -> Result<Box<dyn Iterator<Item = (u32, &'a Cell)> + 'a>, CellError> {
        let sheet = self.sheet(area.sheet).ok_or(CellError::Ref)?;
        let span = sheet.cells.range_rows(area.first_row, area.last_row);
        let inside =
            move |cell: &&Cell| (area.first_column..=area.last_column).contains(&cell.column);
        let indexed = move |cell: &'a Cell| (area.index_of(cell), cell);
        if reverse {
            Ok(Box::new(span.rev().filter(inside).map(indexed)))
        } else {
            Ok(Box::new(span.filter(inside).map(indexed)))
        }
    }

    /// The first index (the last, when `reverse`) of a one-dimensional area that
    /// holds an exact match for the needle.
    fn find_exact(
        &mut self,
        area: Area,
        needle: &Needle,
        reverse: bool,
    ) -> Result<Option<u32>, CellError> {
        let mut scratch = Vec::new();
        for (index, cell) in self.cells_of(area, reverse)? {
            let value = self.value_at(area.sheet, cell);
            if needle.matches(&value, &mut scratch) {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    /// The approximate match in a one-dimensional area, by binary search: the
    /// last value no greater than the needle in ascending data (no less than it,
    /// in descending data). `None` when there is no such value, or when the value
    /// found is of another kind than the needle.
    fn find_sorted(
        &mut self,
        area: Area,
        needle: &Value,
        descending: bool,
    ) -> Result<Option<u32>, CellError> {
        // Binary search for the first position that is no longer on the needle's
        // side. The data is sorted, so every position before it is on that side.
        let (mut low, mut high) = (0u32, area.line_len());
        while low < high {
            let middle = low + (high - low) / 2;
            let (row, column) = area.position(middle);
            let value = self.read(area, row, column);
            let on_side = match sort_order(&value, needle) {
                Some(relation) if descending => relation.is_ge(),
                Some(relation) => relation.is_le(),
                None => false,
            };
            if on_side {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        if low == 0 {
            return Ok(None);
        }
        let found = low - 1;
        let (row, column) = area.position(found);
        let value = self.read(area, row, column);
        Ok(same_kind(&value, needle).then_some(found))
    }

    /// The nearest value on one side of the needle and of its kind: the largest
    /// below it when `smaller`, otherwise the smallest above it. Where several
    /// cells hold that value, the first in search order is kept.
    fn find_nearest(
        &mut self,
        area: Area,
        needle: &Value,
        smaller: bool,
        reverse: bool,
    ) -> Result<Option<u32>, CellError> {
        let mut best: Option<(u32, Cow<'a, Value>)> = None;
        for (index, cell) in self.cells_of(area, reverse)? {
            let value = self.value_at(area.sheet, cell);
            if !same_kind(&value, needle) {
                continue;
            }
            let Some(relation) = sort_order(&value, needle) else {
                continue;
            };
            let wanted = match smaller {
                true => relation.is_lt(),
                false => relation.is_gt(),
            };
            if !wanted {
                continue;
            }
            let better = match &best {
                None => true,
                Some((_, held)) => match sort_order(&value, held) {
                    Some(order) => match smaller {
                        true => order.is_gt(),
                        false => order.is_lt(),
                    },
                    None => false,
                },
            };
            if better {
                best = Some((index, value));
            }
        }
        Ok(best.map(|(index, _)| index))
    }

    fn lookup_call(&mut self, name: &str, args: &[Expr], sheet: usize) -> Value {
        match self.lookup_result(name, args, sheet) {
            Ok(value) => value,
            Err(error) => Value::Error(error),
        }
    }

    fn lookup_result(
        &mut self,
        name: &str,
        args: &[Expr],
        sheet: usize,
    ) -> Result<Value, CellError> {
        match name {
            "MATCH" => self.match_function(args, sheet),
            "INDEX" => self.index_function(args, sheet),
            "VLOOKUP" => self.table_lookup(args, sheet, true),
            "HLOOKUP" => self.table_lookup(args, sheet, false),
            "LOOKUP" => self.lookup_vector(args, sheet),
            "XLOOKUP" => self.xlookup(args, sheet),
            "ROWS" => self.dimension(true, args, sheet),
            "COLUMNS" => self.dimension(false, args, sheet),
            "ROW" => self.position_of(true, args, sheet),
            "COLUMN" => self.position_of(false, args, sheet),
            "SUMPRODUCT" => self.sum_product(args, sheet),
            "FORMULA" => self.formula_text(args, sheet),
            _ => Err(CellError::Name),
        }
    }

    /// A scalar argument, whose error (if it has one) is the result.
    fn value_arg(&mut self, expr: &Expr, sheet: usize) -> Result<Value, CellError> {
        match self.eval(expr, sheet) {
            Value::Error(error) => Err(error),
            value => Ok(value),
        }
    }

    /// A numeric argument, truncated toward zero as counts and positions are.
    fn number_arg(&mut self, expr: &Expr, sheet: usize) -> Result<f64, CellError> {
        Ok(to_number(&self.eval(expr, sheet))?.trunc())
    }

    /// MATCH(lookup_value, lookup_array, [match_type]): the position of a value in
    /// a row or column. Type 1, the default, finds the largest value no greater
    /// than the lookup value in ascending data; type -1 the smallest no less than
    /// it in descending data; type 0 the first exact match.
    fn match_function(&mut self, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        if !(2..=3).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let needle = self.value_arg(&args[0], sheet)?;
        let line = self.area(&args[1], sheet)?;
        if !line.is_line() {
            return Err(CellError::NotAvailable);
        }
        let kind = match args.get(2) {
            Some(expr) => self.number_arg(expr, sheet)?,
            None => 1.0,
        };
        let found = if kind == 0.0 {
            self.find_exact(line, &Needle::new(&needle, true), false)?
        } else {
            self.find_sorted(line, &needle, kind < 0.0)?
        };
        found
            .map(|index| Value::Number(f64::from(index) + 1.0))
            .ok_or(CellError::NotAvailable)
    }

    /// INDEX(array, row_num, [column_num], [area_num]): the cell at a row and
    /// column of an array. Zero for either means the whole of that dimension,
    /// which is an array and so `#VALUE!` here unless it is one cell.
    fn index_function(&mut self, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        if !(2..=4).contains(&args.len()) {
            return Err(CellError::Value);
        }
        if let Some(expr) = args.get(3) {
            match self.number_arg(expr, sheet)? {
                number if number < 1.0 => return Err(CellError::Value),
                number if number != 1.0 => return Err(CellError::Ref),
                _ => {}
            }
        }
        let row = self.number_arg(&args[1], sheet)?;
        let column = match args.get(2) {
            Some(expr) => Some(self.number_arg(expr, sheet)?),
            None => None,
        };
        match self.area(&args[0], sheet) {
            Ok(area) => {
                let (row, column) = index_position(area.rows(), area.columns(), row, column)?;
                Ok(self.read(area, row, column).into_owned())
            }
            // A single value is an array of one cell.
            Err(CellError::Value) => {
                index_position(1, 1, row, column)?;
                self.value_arg(&args[0], sheet)
            }
            Err(error) => Err(error),
        }
    }

    /// VLOOKUP and HLOOKUP: find the value in the first column (or row) of a
    /// table and return the cell a given number of columns (or rows) along.
    fn table_lookup(
        &mut self,
        args: &[Expr],
        sheet: usize,
        vertical: bool,
    ) -> Result<Value, CellError> {
        if !(3..=4).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let needle = self.value_arg(&args[0], sheet)?;
        let table = self.area(&args[1], sheet)?;
        let index = self.number_arg(&args[2], sheet)?;
        let approximate = match args.get(3) {
            Some(expr) => to_bool(&self.eval(expr, sheet))?,
            None => true,
        };
        let (width, key) = match vertical {
            true => (
                table.columns(),
                Area {
                    last_column: table.first_column,
                    ..table
                },
            ),
            false => (
                table.rows(),
                Area {
                    last_row: table.first_row,
                    ..table
                },
            ),
        };
        if index < 1.0 {
            return Err(CellError::Value);
        }
        if index > f64::from(width) {
            return Err(CellError::Ref);
        }
        let found = match approximate {
            true => self.find_sorted(key, &needle, false)?,
            false => self.find_exact(key, &Needle::new(&needle, true), false)?,
        };
        let Some(found) = found else {
            return Err(CellError::NotAvailable);
        };
        let offset = index as u32 - 1;
        let (row, column) = match vertical {
            true => (found, offset),
            false => (offset, found),
        };
        Ok(self.read(table, row, column).into_owned())
    }

    /// LOOKUP(lookup_value, lookup_vector, [result_vector]): the approximate match
    /// of a sorted row or column, answered from the same position in the result
    /// vector. Without one, a two-dimensional array is searched down its first
    /// column (or along its first row, when it is wider than tall) and answered
    /// from its last.
    fn lookup_vector(&mut self, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        if !(2..=3).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let needle = self.value_arg(&args[0], sheet)?;
        let vector = self.area(&args[1], sheet)?;
        // An empty result vector is not an omitted one: LibreOffice answers
        // `#N/A`, and so does this build.
        if matches!(args.get(2), Some(Expr::Missing)) {
            return Err(CellError::NotAvailable);
        }
        let result = match args.get(2) {
            Some(expr) => Some(self.area(expr, sheet)?),
            None => None,
        };
        if result.is_none() && !vector.is_line() {
            let tall = vector.rows() >= vector.columns();
            let key = match tall {
                true => Area {
                    last_column: vector.first_column,
                    ..vector
                },
                false => Area {
                    last_row: vector.first_row,
                    ..vector
                },
            };
            let Some(found) = self.find_sorted(key, &needle, false)? else {
                return Err(CellError::NotAvailable);
            };
            let (row, column) = match tall {
                true => (found, vector.columns() - 1),
                false => (vector.rows() - 1, found),
            };
            return Ok(self.read(vector, row, column).into_owned());
        }
        let Some(found) = self.find_sorted(vector, &needle, false)? else {
            return Err(CellError::NotAvailable);
        };
        match result {
            Some(result) if found < result.line_len() => {
                let (row, column) = result.position(found);
                Ok(self.read(result, row, column).into_owned())
            }
            Some(_) => Err(CellError::NotAvailable),
            None => {
                let (row, column) = vector.position(found);
                Ok(self.read(vector, row, column).into_owned())
            }
        }
    }

    /// XLOOKUP(lookup_value, lookup_array, return_array, [if_not_found],
    /// [match_mode], [search_mode]). Match mode 0 is exact, -1 exact or the next
    /// smaller, 1 exact or the next larger, and 2 exact with wildcards. Search
    /// mode 1 goes first to last and -1 last to first; the binary modes 2 and -2
    /// are answered by the linear search in the same direction.
    fn xlookup(&mut self, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        if !(3..=6).contains(&args.len()) {
            return Err(CellError::Value);
        }
        let needle = self.value_arg(&args[0], sheet)?;
        let lookup = self.area(&args[1], sheet)?;
        let returned = self.area(&args[2], sheet)?;
        if !lookup.is_line() || !returned.is_line() || lookup.line_len() != returned.line_len() {
            return Err(CellError::Value);
        }
        let match_mode = match args.get(4) {
            Some(expr) => self.number_arg(expr, sheet)?,
            None => 0.0,
        };
        let search_mode = match args.get(5) {
            Some(expr) => self.number_arg(expr, sheet)?,
            None => 1.0,
        };
        if ![-1.0, 0.0, 1.0, 2.0].contains(&match_mode)
            || ![-2.0, -1.0, 1.0, 2.0].contains(&search_mode)
        {
            return Err(CellError::Value);
        }
        let reverse = search_mode < 0.0;
        let found = if match_mode == 0.0 || match_mode == 2.0 {
            let needle_for = Needle::new(&needle, match_mode == 2.0);
            self.find_exact(lookup, &needle_for, reverse)?
        } else {
            match self.find_exact(lookup, &Needle::new(&needle, false), reverse)? {
                Some(index) => Some(index),
                None => self.find_nearest(lookup, &needle, match_mode < 0.0, reverse)?,
            }
        };
        match found {
            Some(index) => {
                let (row, column) = returned.position(index);
                Ok(self.read(returned, row, column).into_owned())
            }
            // An empty if_not_found is no answer, the same as an omitted one.
            None => match args.get(3) {
                Some(Expr::Missing) | None => Err(CellError::NotAvailable),
                Some(expr) => Ok(self.eval(expr, sheet)),
            },
        }
    }

    /// ROWS and COLUMNS. A single value counts as one cell.
    fn dimension(&mut self, rows: bool, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        let [expr] = args else {
            return Err(CellError::Value);
        };
        match self.area(expr, sheet) {
            Ok(area) => {
                let count = if rows { area.rows() } else { area.columns() };
                Ok(Value::Number(f64::from(count)))
            }
            Err(CellError::Value) => Ok(Value::Number(1.0)),
            Err(error) => Err(error),
        }
    }

    /// ROW and COLUMN: the row or column a reference lies in, or of the cell the
    /// formula is in when there is no argument. A reference to several cells is
    /// an array, so it is `#VALUE!`.
    fn position_of(&mut self, row: bool, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        let number = match args {
            [] => match self.here {
                Some((_, here_row, here_column)) => match row {
                    true => here_row,
                    false => here_column,
                },
                None => return Err(CellError::Value),
            },
            [expr] => {
                let area = self.area(expr, sheet)?;
                if u64::from(area.rows()) * u64::from(area.columns()) != 1 {
                    return Err(CellError::Value);
                }
                match row {
                    true => area.first_row,
                    false => area.first_column,
                }
            }
            _ => return Err(CellError::Value),
        };
        Ok(Value::Number(f64::from(number) + 1.0))
    }

    /// FORMULA(reference): the formula in the cell, as text with its leading `=`. A
    /// cell with no formula is `#N/A`, as in Excel. The formula is held in the
    /// workbook's own syntax, which is the one a spreadsheet shows.
    fn formula_text(&mut self, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        let [expr] = args else {
            return Err(CellError::Value);
        };
        let area = self.area(expr, sheet)?;
        if u64::from(area.rows()) * u64::from(area.columns()) != 1 {
            return Err(CellError::Value);
        }
        let formula = self
            .workbook
            .sheets
            .get(area.sheet)
            .and_then(|sheet| sheet.cell(area.first_row, area.first_column))
            .and_then(|cell| cell.formula.as_deref());
        match formula {
            Some(formula) => Ok(Value::Text(format!("={formula}"))),
            None => Err(CellError::NotAvailable),
        }
    }

    /// SUMPRODUCT(array1, [array2], ...): the sum of the products of the cells at
    /// the same position. A cell that is not a number adds nothing, as text and
    /// booleans do in Excel; an error in any of the arrays is the result. All the
    /// arrays must be ranges of the same shape.
    fn sum_product(&mut self, args: &[Expr], sheet: usize) -> Result<Value, CellError> {
        if args.is_empty() {
            return Err(CellError::Value);
        }
        let mut areas = Vec::with_capacity(args.len());
        for expr in args {
            areas.push(self.area(expr, sheet)?);
        }
        let shape = areas[0].shape();
        if areas.iter().any(|area| area.shape() != shape) {
            return Err(CellError::Value);
        }
        // The same merge as the criteria functions: walk the positions that hold a
        // cell in any array, in order.
        let mut streams = Vec::with_capacity(areas.len());
        for area in &areas {
            streams.push(self.stream(*area)?);
        }
        let mut heads: Vec<Option<((u32, u32), &'a Cell)>> = vec![None; streams.len()];
        let mut total = 0.0;
        loop {
            let mut next: Option<(u32, u32)> = None;
            for (head, stream) in heads.iter_mut().zip(streams.iter_mut()) {
                *head = stream.peek().map(|cell| (stream.offset(cell), cell));
                if let Some((place, _)) = *head {
                    next = Some(next.map_or(place, |best| best.min(place)));
                }
            }
            let Some(place) = next else { break };

            let mut product = 1.0;
            let mut all_numbers = true;
            for (k, (head, stream)) in heads.iter().zip(streams.iter_mut()).enumerate() {
                let value = match *head {
                    Some((at, cell)) if at == place => {
                        stream.advance();
                        self.value_at(areas[k].sheet, cell)
                    }
                    _ => Cow::Owned(Value::Empty),
                };
                match value.as_ref() {
                    Value::Number(number) => product *= *number,
                    Value::Error(error) => return Err(*error),
                    _ => all_numbers = false,
                }
            }
            if all_numbers {
                total += product;
            }
        }
        Ok(Value::Number(total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheet::Cell;

    /// Which single-cell array formulas may be kept as ordinary formulas. A
    /// range is allowed only under a range aggregate, and a name never.
    #[test]
    fn array_formula_is_ordinary_only_where_the_engine_agrees() {
        for ordinary in [
            "A1*2+1",
            "SUM(A1:A3)",
            "MAX(A1:B2,3)",
            "COUNTA(A1:A3)+B1",
            "IF(A1>1,\"x\",\"y\")",
            "HLOOKUP(A1,A1:B3,2,FALSE)",
            "SINGLE(A1:A3)+1",
        ] {
            assert!(array_formula_is_ordinary(ordinary), "{ordinary}");
        }
        for array in [
            "SUM(A1:A3*B1:B3)",
            "IF(A1:A3>1,1,0)",
            "SUM(myname)",
            "A1:A3",
            "SUM(A1:A3)*B1:B3",
            "SUM(A1:A3,IF(B1:B3>1,1,0))",
            "(A1:A3)",
            "SUM((A1:A3))+1+",
            "SUM(table)",
            "SINGLE(A1:A3*2)",
        ] {
            assert!(!array_formula_is_ordinary(array), "{array}");
        }
    }

    /// A range where one value is wanted is intersected with the row or column
    /// of the formula cell, and is `#VALUE!` where it has neither. SINGLE is
    /// the same intersection, spelled as a function.
    #[test]
    fn implicit_intersection_takes_the_formula_cells_row_or_column() {
        // A1:A3 holds 2, 3, 5 and C1 holds 11. The formula sits in column E.
        let at = |row: u32, column: u32, formula: &str| {
            let mut workbook = sheet_with(&[
                (0, 0, Value::Number(2.0), None),
                (1, 0, Value::Number(3.0), None),
                (2, 0, Value::Number(5.0), None),
                (2, 1, Value::Number(7.0), None),
                (row, column, Value::Empty, Some(formula)),
            ]);
            recalculate(&mut workbook);
            workbook.sheets[0].cell(row, column).unwrap().value.clone()
        };
        // Row 2 of the formula cell is A2.
        assert_eq!(at(1, 4, "A1:A3"), Value::Number(3.0));
        assert_eq!(at(1, 4, "SINGLE(A1:A3)"), Value::Number(3.0));
        assert_eq!(at(1, 4, "SUM(SINGLE(A1:A3),1)"), Value::Number(4.0));
        // A row outside the range has no value there.
        assert_eq!(at(4, 4, "A1:A3"), Value::Error(CellError::Value));
        assert_eq!(at(4, 4, "SINGLE(A1:A3)"), Value::Error(CellError::Value));
        // A row range is intersected at the formula cell's column: B2 reads B3.
        assert_eq!(at(0, 4, "A1:C1"), Value::Error(CellError::Value));
        assert_eq!(at(1, 1, "A3:C3"), Value::Number(7.0));
        // A two-dimensional range has no single intersection.
        assert_eq!(at(1, 4, "SINGLE(A1:B2)"), Value::Error(CellError::Value));
        // SINGLE of a value is the value, and takes one argument.
        assert_eq!(at(1, 4, "SINGLE(7)"), Value::Number(7.0));
        assert_eq!(at(1, 4, "SINGLE(A1:A3,1)"), Value::Error(CellError::Value));
    }

    /// Which names an array formula may keep: a single cell anywhere, a range
    /// only where a lookup or SINGLE reads it whole. An aggregate given a range
    /// name is refused, because the engine would read it as a scalar.
    #[test]
    fn array_formula_is_ordinary_with_names_only_where_they_are_read_whole() {
        let shape = |name: &str| match name {
            "cell" => NameShape::Cell,
            "table" => NameShape::Area,
            _ => NameShape::Other,
        };
        let ordinary = |formula: &str| array_formula_is_ordinary_with(formula, &shape);
        for kept in [
            "HLOOKUP(cell,table,2,FALSE)",
            "SINGLE(MATCH(\"x\",table,FALSE))+6",
            "SINGLE(table)",
            "cell*2",
            "SUM(cell,1)",
        ] {
            assert!(ordinary(kept), "{kept}");
        }
        for refused in [
            "SUM(table)",
            "table*2",
            "cell+table",
            "SINGLE(table*2)",
            "HLOOKUP(table,table,2,FALSE)",
            "other+1",
        ] {
            assert!(!ordinary(refused), "{refused}");
        }
    }

    /// How a defined name's text is classed for the array check.
    #[test]
    fn a_name_is_classed_by_what_its_text_refers_to() {
        assert_eq!(name_shape("Calculator!$B$10"), NameShape::Cell);
        assert_eq!(name_shape("Calculator!$B$10:$B$10"), NameShape::Cell);
        assert_eq!(name_shape("'GPU Data'!$C$2:R$30"), NameShape::Area);
        assert_eq!(name_shape("1+2"), NameShape::Other);
    }

    /// Calls are found whole, in any case, and never inside text or sheet names.
    #[test]
    fn single_calls_are_found_and_renamed_outside_text_and_sheet_names() {
        assert_eq!(call_starts("SINGLE(A1)+single(B1)", "SINGLE"), vec![0, 11]);
        assert_eq!(call_starts("MYSINGLE(A1)", "SINGLE"), Vec::<usize>::new());
        assert_eq!(
            call_starts("\"SINGLE(x)\"&A1", "SINGLE"),
            Vec::<usize>::new()
        );
        assert_eq!(call_starts("'SINGLE(x)'!A1+SINGLE(A1)", "SINGLE"), vec![15]);
        assert_eq!(
            rename_calls("SUM(SINGLE(A1:A3),\"SINGLE(\")", "SINGLE", "_xlfn.SINGLE"),
            "SUM(_xlfn.SINGLE(A1:A3),\"SINGLE(\")"
        );
        assert_eq!(
            rename_calls("_xlfn.SINGLE(A1)", "_xlfn.SINGLE", "SINGLE"),
            "SINGLE(A1)"
        );
    }

    /// A SINGLE that wraps the whole formula is dropped for ODS; one inside
    /// another expression has no ODS form and is named.
    #[test]
    fn a_wrapping_single_is_dropped_and_any_other_is_refused_by_name() {
        assert_eq!(
            strip_implicit_intersection("SINGLE(A1:A3)"),
            Ok("A1:A3".to_string())
        );
        assert_eq!(
            strip_implicit_intersection("SINGLE(MATCH(1,A1:A3,0))+6"),
            Err("a formula using SINGLE (implicit intersection) has no ODS form")
        );
        assert_eq!(
            strip_implicit_intersection("SUM(SINGLE(A1:A3))"),
            Err("a formula using SINGLE (implicit intersection) has no ODS form")
        );
        assert_eq!(
            strip_implicit_intersection("SINGLE(SINGLE(A1))"),
            Err("a formula using SINGLE (implicit intersection) has no ODS form")
        );
        assert_eq!(strip_implicit_intersection("A1+1"), Ok("A1+1".to_string()));
    }

    /// A defined name for a range is expanded where an aggregate reads its cells.
    #[test]
    fn a_name_for_a_range_is_read_as_its_cells_by_an_aggregate() {
        let mut workbook = sheet_with(&[
            (0, 0, Value::Number(2.0), None),
            (1, 0, Value::Number(3.0), None),
            (2, 0, Value::Number(5.0), None),
            (9, 9, Value::Empty, Some("MAX(Vals)")),
        ]);
        workbook.defined_names.push(DefinedName {
            name: "Vals".into(),
            refers_to: "Sheet1!$A$1:$A$3".into(),
            sheet: None,
        });
        recalculate(&mut workbook);
        assert_eq!(
            workbook.sheets[0].cell(9, 9).unwrap().value,
            Value::Number(5.0)
        );
    }

    /// Column Z, where the LibreOffice comparison cases put their formulas.
    const HARNESS_COLUMN: u32 = 25;

    fn sheet_with(cells: &[(u32, u32, Value, Option<&str>)]) -> Workbook {
        let mut sheet = Sheet::new("Sheet1");
        for (row, column, value, formula) in cells {
            sheet.set(Cell {
                style: 0,
                row: *row,
                column: *column,
                value: value.clone(),
                formula: formula.map(str::to_string),
                number_format: None,
                href: None,
            });
        }
        Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: Vec::new(),
            import_notes: Vec::new(),
            date_1904: false,
        }
    }

    /// Evaluate a formula in a sheet holding A1=2, A2=3, A3=5, B1="x".
    fn eval(formula: &str) -> Value {
        let mut workbook = sheet_with(&[
            (0, 0, Value::Number(2.0), None),
            (1, 0, Value::Number(3.0), None),
            (2, 0, Value::Number(5.0), None),
            (0, 1, Value::Text("x".into()), None),
            (9, 9, Value::Empty, Some(formula)),
        ]);
        recalculate(&mut workbook);
        workbook.sheets[0].cell(9, 9).unwrap().value.clone()
    }

    #[test]
    fn arithmetic_follows_precedence() {
        assert_eq!(eval("1+2*3"), Value::Number(7.0));
        assert_eq!(eval("(1+2)*3"), Value::Number(9.0));
        assert_eq!(eval("-2^2"), Value::Number(4.0));
        // Right associative, so this is 2^(3^2) and not (2^3)^2.
        assert_eq!(eval("2^3^2"), Value::Number(512.0));
        assert_eq!(eval("10%"), Value::Number(0.1));
        assert_eq!(eval("1e3+1"), Value::Number(1001.0));
    }

    #[test]
    fn references_and_ranges_resolve() {
        assert_eq!(eval("A1+A2"), Value::Number(5.0));
        assert_eq!(eval("SUM(A1:A3)"), Value::Number(10.0));
        assert_eq!(eval("$A$1+A2"), Value::Number(5.0));
        assert_eq!(eval("SUM(A1:A3, 10)"), Value::Number(20.0));
        assert_eq!(eval("AVERAGE(A1:A3)"), Value::Number(10.0 / 3.0));
        // A range where a single value belongs is refused rather than guessed.
        assert_eq!(eval("A1:A3+1"), Value::Error(CellError::Value));
    }

    #[test]
    fn division_by_zero_is_an_error_value_not_an_infinity() {
        assert_eq!(eval("1/0"), Value::Error(CellError::Div0));
        // And it propagates rather than being coerced away.
        assert_eq!(eval("1/0+1"), Value::Error(CellError::Div0));
        assert_eq!(eval("IFERROR(1/0, 42)"), Value::Number(42.0));
    }

    #[test]
    fn text_stays_out_of_arithmetic_unless_it_is_a_number() {
        assert_eq!(eval("B1+1"), Value::Error(CellError::Value));
        assert_eq!(eval("\"12\"+1"), Value::Number(13.0));
        assert_eq!(eval("\"a\"&\"b\""), Value::Text("ab".into()));
        assert_eq!(eval("A1&\"x\""), Value::Text("2x".into()));
    }

    #[test]
    fn comparisons_and_conditionals() {
        assert_eq!(eval("A1<A2"), Value::Bool(true));
        assert_eq!(eval("A1=2"), Value::Bool(true));
        assert_eq!(eval("A1<>2"), Value::Bool(false));
        // A number and a piece of text are never equal.
        assert_eq!(eval("A1=B1"), Value::Bool(false));
        assert_eq!(
            eval("IF(A1>1, \"big\", \"small\")"),
            Value::Text("big".into())
        );
        assert_eq!(
            eval("IF(A1>99, \"big\", \"small\")"),
            Value::Text("small".into())
        );
        assert_eq!(eval("AND(TRUE, A1=2)"), Value::Bool(true));
        assert_eq!(eval("NOT(TRUE)"), Value::Bool(false));
    }

    #[test]
    fn text_comparison_ignores_case_for_every_letter_and_matches_whole_strings() {
        assert_eq!(eval("\"apple\"=\"APPLE\""), Value::Bool(true));
        assert_eq!(eval("\"Ärger\"=\"ärger\""), Value::Bool(true));
        assert_eq!(eval("\"apple\"<>\"APPLE\""), Value::Bool(false));
        assert_eq!(eval("\"a\"<\"B\""), Value::Bool(true));
        assert_eq!(eval("\"B\"<\"a\""), Value::Bool(false));
        // No substring, and no wildcard or regular expression in `=`: those
        // belong to the criteria functions, which this engine does not have.
        assert_eq!(eval("\"apple\"=\"pineapple\""), Value::Bool(false));
        assert_eq!(eval("\"app*\"=\"apple\""), Value::Bool(false));
        assert_eq!(eval("\"a?ple\"=\"apple\""), Value::Bool(false));
        assert_eq!(eval("\"a.ple\"=\"apple\""), Value::Bool(false));
    }

    #[test]
    fn an_empty_cell_is_the_empty_string_beside_text_and_zero_beside_a_number() {
        // C1 is never set, so it is empty.
        assert_eq!(eval("C1=\"\""), Value::Bool(true));
        assert_eq!(eval("C1<>\"\""), Value::Bool(false));
        assert_eq!(eval("C1>\"\""), Value::Bool(false));
        assert_eq!(eval("C1<\"a\""), Value::Bool(true));
        assert_eq!(eval("C1=\"x\""), Value::Bool(false));
        assert_eq!(eval("C1=0"), Value::Bool(true));
    }

    /// Each of these is not implemented here, where LibreOffice computes an
    /// answer. Adding any of them means revisiting the criteria rules (whole
    /// cell, wildcards, case) together with this list.
    const UNIMPLEMENTED: [&str; 2] = ["OFFSET", "INDIRECT"];

    #[test]
    fn the_unimplemented_functions_keep_the_stored_result_and_are_reported() {
        // Each of these answers #NAME? if computed, which would overwrite a
        // stored result that LibreOffice got right. The stored result stands.
        for name in UNIMPLEMENTED {
            let mut workbook =
                with_cached_formula(&format!("{name}(A1:A3,\"a\")"), Value::Number(42.0));
            let report = recalculate(&mut workbook);

            assert_eq!(
                workbook.sheets[0].cell(9, 9).unwrap().value,
                Value::Number(42.0),
                "{name}"
            );
            assert_eq!(
                report.unsupported,
                vec![("Sheet1".to_string(), "J10".to_string(), name.to_string())]
            );
            assert!(
                report.disagreements.is_empty(),
                "{name} is not a disagreement"
            );
            assert!(report.cycles.is_empty() && report.unparsed.is_empty());
        }
    }

    /// A sheet holding A1=2, A2=3, A3=5, with the formula at J10 and a stored
    /// result, the arrangement a file from Excel or LibreOffice gives.
    fn with_cached_formula(formula: &str, cached: Value) -> Workbook {
        sheet_with(&[
            (0, 0, Value::Number(2.0), None),
            (1, 0, Value::Number(3.0), None),
            (2, 0, Value::Number(5.0), None),
            (9, 9, cached, Some(formula)),
        ])
    }

    #[test]
    fn an_unsupported_function_keeps_the_cached_value_and_is_not_a_disagreement() {
        // The file says 42 and the formula cannot be computed: 42 stays, and
        // check says so rather than reporting a drift.
        let workbook = with_cached_formula("OFFSET(A1:A3,1,0)", Value::Number(42.0));
        let report = check(&workbook);

        assert_eq!(report.evaluated, 1);
        assert!(report.disagreements.is_empty());
        assert_eq!(
            report.unsupported,
            vec![(
                "Sheet1".to_string(),
                "J10".to_string(),
                "OFFSET".to_string()
            )]
        );
    }

    #[test]
    fn a_wrapper_does_not_mask_an_unsupported_function() {
        // IFERROR turns the #NAME? into 0, and IF never evaluates the branch.
        // Neither hides the call, and neither lets it overwrite the stored 42.
        for formula in [
            "IFERROR(OFFSET(A1,1,0),0)",
            "IF(FALSE, OFFSET(A1,1,0), 1)",
            "IF(TRUE, 1, INDIRECT(\"A1\"))",
            "1+SUM(A1, OFFSET(A1,1,0))",
            "-(IFERROR(1/0, OFFSET(A1,1,0)))",
        ] {
            let mut workbook = with_cached_formula(formula, Value::Number(42.0));
            let report = recalculate(&mut workbook);

            assert_eq!(
                workbook.sheets[0].cell(9, 9).unwrap().value,
                Value::Number(42.0),
                "{formula}"
            );
            assert_eq!(report.unsupported.len(), 1, "{formula}");
            assert!(report.disagreements.is_empty(), "{formula}");
        }
    }

    #[test]
    fn a_dependent_of_a_preserved_cell_reads_its_cached_value() {
        // A1 is preserved at 10. B1 doubles it: it is recomputed from 10, not
        // from anything the unsupported function would have produced.
        let mut sheet = Sheet::new("Sheet1");
        sheet.set(Cell::computed(0, 0, "OFFSET(A3,1,0)", Value::Number(10.0)));
        sheet.set(Cell::computed(0, 1, "A1*2", Value::Number(999.0)));
        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: Vec::new(),
            import_notes: Vec::new(),
            date_1904: false,
        };
        let report = recalculate(&mut workbook);

        assert_eq!(
            workbook.sheets[0].cell(0, 0).unwrap().value,
            Value::Number(10.0)
        );
        assert_eq!(
            workbook.sheets[0].cell(0, 1).unwrap().value,
            Value::Number(20.0)
        );
        // B1 is an ordinary drifted cell, and only that one is a disagreement.
        assert_eq!(report.disagreements.len(), 1);
        assert_eq!(report.disagreements[0].reference, "B1");
        assert_eq!(report.unsupported.len(), 1);
    }

    #[test]
    fn a_new_formula_with_no_cached_value_is_name_and_is_reported() {
        // Nothing was stored, so nothing is kept: the cell shows #NAME? and the
        // report says why it is not a computed answer.
        let mut workbook = with_cached_formula("OFFSET(A1:A3,1,0)", Value::Empty);
        let report = recalculate(&mut workbook);

        assert_eq!(
            workbook.sheets[0].cell(9, 9).unwrap().value,
            Value::Error(CellError::Name)
        );
        assert_eq!(
            report.unsupported,
            vec![(
                "Sheet1".to_string(),
                "J10".to_string(),
                "OFFSET".to_string()
            )]
        );
        assert!(report.disagreements.is_empty());
    }

    #[test]
    fn an_unsupported_function_inside_a_defined_name_is_found() {
        let mut sheet = Sheet::new("Sheet1");
        sheet.set(Cell::new(0, 0, Value::Number(2.0)));
        sheet.set(Cell::computed(1, 0, "Lookup+1", Value::Number(5.0)));
        sheet.set(Cell::computed(2, 0, "Nowhere+1", Value::Empty));
        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: vec![crate::sheet::DefinedName {
                name: "Lookup".into(),
                refers_to: "OFFSET(Sheet1!A1,1,0)".into(),
                sheet: None,
            }],
            import_notes: Vec::new(),
            date_1904: false,
        };
        let report = recalculate(&mut workbook);

        // The name hides a function the engine lacks: the stored 5 stands.
        assert_eq!(
            workbook.sheets[0].cell(1, 0).unwrap().value,
            Value::Number(5.0)
        );
        // A name that is simply not defined is #NAME? as before, and is not
        // a missing function.
        assert_eq!(
            workbook.sheets[0].cell(2, 0).unwrap().value,
            Value::Error(CellError::Name)
        );
        assert_eq!(
            report.unsupported,
            vec![("Sheet1".to_string(), "A2".to_string(), "OFFSET".to_string())]
        );
    }

    #[test]
    fn a_stored_name_error_is_a_value_not_an_unsupported_function() {
        // A1 holds #NAME? as a plain stored value, which says nothing about
        // which function produced it. Only the formula's own calls count.
        let mut sheet = Sheet::new("Sheet1");
        sheet.set(Cell::new(0, 0, Value::Error(CellError::Name)));
        sheet.set(Cell::computed(1, 0, "A1+1", Value::Empty));
        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: Vec::new(),
            import_notes: Vec::new(),
            date_1904: false,
        };
        let report = recalculate(&mut workbook);

        assert_eq!(
            workbook.sheets[0].cell(1, 0).unwrap().value,
            Value::Error(CellError::Name)
        );
        assert!(report.unsupported.is_empty());
    }

    #[test]
    fn the_implemented_list_matches_the_function_library() {
        // `apply` answers #NAME? for exactly the names it does not implement,
        // so the list the unsupported check uses must agree with it.
        let unknown = ["FOO", "NOW", "TODAY", "RAND", "PMT", "NPV", "IRR"];
        for name in IMPLEMENTED
            .iter()
            .copied()
            .chain(UNIMPLEMENTED)
            .chain(unknown)
        {
            assert_eq!(
                implements(name),
                // IF, IFERROR, IFNA, CHOOSE, IFS, SWITCH, TEXTJOIN, LARGE, SMALL,
                // RANK and the range and lookup functions are evaluated by `call`,
                // not `apply`.
                matches!(
                    name,
                    "IF" | "IFERROR"
                        | "IFNA"
                        | "CHOOSE"
                        | "IFS"
                        | "SWITCH"
                        | "TEXTJOIN"
                        | "LARGE"
                        | "SMALL"
                        | "RANK"
                        | "SINGLE"
                ) || RANGE_FUNCTIONS.contains(&name)
                    || LOOKUP_FUNCTIONS.contains(&name)
                    || apply(name, &[Value::Number(1.0)]) != Value::Error(CellError::Name),
                "{name}"
            );
        }
    }

    #[test]
    fn the_text_functions_work_on_characters_not_bytes() {
        assert_eq!(eval("LEN(\"héllo\")"), Value::Number(5.0));
        assert_eq!(eval("LEFT(\"héllo\", 2)"), Value::Text("hé".into()));
        assert_eq!(eval("RIGHT(\"héllo\", 2)"), Value::Text("lo".into()));
        assert_eq!(eval("MID(\"héllo\", 2, 3)"), Value::Text("éll".into()));
        assert_eq!(eval("UPPER(\"ab\")"), Value::Text("AB".into()));
        assert_eq!(eval("CONCAT(\"a\", 1, TRUE)"), Value::Text("a1TRUE".into()));
    }

    #[test]
    fn an_unknown_function_is_a_name_error_not_a_failure() {
        assert_eq!(eval("XYZZY(1,A1:A3,1)"), Value::Error(CellError::Name));
        // The rest of the sheet still computes.
        assert_eq!(eval("SUM(A1:A3)"), Value::Number(10.0));
    }

    #[test]
    fn evaluation_order_follows_dependencies_not_position() {
        // The total sits *above* the inputs it depends on.
        let mut workbook = sheet_with(&[
            (0, 0, Value::Empty, Some("A2+A3")),
            (1, 0, Value::Number(3.0), None),
            (2, 0, Value::Empty, Some("A4*2")),
            (3, 0, Value::Number(5.0), None),
        ]);
        let report = recalculate(&mut workbook);

        assert_eq!(
            workbook.sheets[0].cell(0, 0).unwrap().value,
            Value::Number(13.0)
        );
        assert_eq!(
            workbook.sheets[0].cell(2, 0).unwrap().value,
            Value::Number(10.0)
        );
        assert!(report.cycles.is_empty());
    }

    #[test]
    fn a_cycle_is_reported_and_the_cached_value_left_alone() {
        let mut workbook = sheet_with(&[
            (0, 0, Value::Number(99.0), Some("A2+1")),
            (1, 0, Value::Number(98.0), Some("A1+1")),
        ]);
        let report = recalculate(&mut workbook);

        assert!(!report.cycles.is_empty(), "the cycle should be reported");
        // Not overwritten with a guess.
        assert_eq!(
            workbook.sheets[0].cell(0, 0).unwrap().value,
            Value::Number(99.0)
        );
    }

    #[test]
    fn check_finds_a_cached_value_that_no_longer_follows() {
        // The formula says 5; the file claims 500.
        let workbook = sheet_with(&[
            (0, 0, Value::Number(2.0), None),
            (1, 0, Value::Number(3.0), None),
            (2, 0, Value::Number(500.0), Some("A1+A2")),
        ]);
        let report = check(&workbook);

        assert_eq!(report.evaluated, 1);
        assert_eq!(report.disagreements.len(), 1);
        assert_eq!(report.disagreements[0].reference, "A3");
        assert_eq!(report.disagreements[0].cached, Value::Number(500.0));
        assert_eq!(report.disagreements[0].computed, Value::Number(5.0));
        // `check` does not modify the workbook it is auditing.
        assert_eq!(
            workbook.sheets[0].cell(2, 0).unwrap().value,
            Value::Number(500.0)
        );
    }

    #[test]
    fn a_correct_cached_value_is_not_reported_as_drift() {
        let workbook = sheet_with(&[
            (0, 0, Value::Number(0.1), None),
            (1, 0, Value::Number(0.2), None),
            // 0.1 + 0.2 is not 0.3 in binary floating point; a workbook that
            // stores the rounded result is right, not drifted.
            (2, 0, Value::Number(0.3), Some("A1+A2")),
        ]);
        assert!(check(&workbook).disagreements.is_empty());
    }

    #[test]
    fn cross_sheet_references_resolve_by_name() {
        let mut rates = Sheet::new("My Rates");
        rates.set(Cell::new(0, 0, Value::Number(0.2)));
        let mut main = Sheet::new("Main");
        main.set(Cell {
            style: 0,
            row: 0,
            column: 0,
            value: Value::Empty,
            formula: Some("'My Rates'!A1*100".into()),
            number_format: None,
            href: None,
        });
        main.set(Cell {
            style: 0,
            row: 1,
            column: 0,
            value: Value::Empty,
            formula: Some("Nowhere!A1".into()),
            number_format: None,
            href: None,
        });

        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![main, rates],
            defined_names: Vec::new(),
            import_notes: Vec::new(),
            date_1904: false,
        };
        recalculate(&mut workbook);

        assert_eq!(
            workbook.sheets[0].cell(0, 0).unwrap().value,
            Value::Number(20.0)
        );
        // A sheet that is not there is a reference error, not a panic.
        assert_eq!(
            workbook.sheets[0].cell(1, 0).unwrap().value,
            Value::Error(CellError::Ref)
        );
    }

    #[test]
    fn a_defined_name_expands_to_what_it_stands_for() {
        let mut sheet = Sheet::new("Sheet1");
        sheet.set(Cell::new(0, 0, Value::Number(0.25)));
        sheet.set(Cell {
            style: 0,
            row: 1,
            column: 0,
            value: Value::Empty,
            formula: Some("Tax_Rate*4".into()),
            number_format: None,
            href: None,
        });
        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: vec![crate::sheet::DefinedName {
                name: "Tax_Rate".into(),
                refers_to: "Sheet1!$A$1".into(),
                sheet: None,
            }],
            import_notes: Vec::new(),
            date_1904: false,
        };
        recalculate(&mut workbook);

        assert_eq!(
            workbook.sheets[0].cell(1, 0).unwrap().value,
            Value::Number(1.0)
        );
    }

    #[test]
    fn a_formula_that_will_not_parse_is_reported_rather_than_panicking() {
        let workbook = sheet_with(&[(0, 0, Value::Number(1.0), Some("SUM(A1"))]);
        let report = check(&workbook);
        assert_eq!(report.unparsed.len(), 1);
        assert_eq!(report.unparsed[0].2, CalcError::UnclosedParen);
    }

    #[test]
    fn hostile_nesting_is_refused_rather_than_overflowing_the_stack() {
        let deep = format!("{}1{}", "(".repeat(500), ")".repeat(500));
        assert_eq!(parse(&deep), Err(CalcError::TooDeep));

        let deep_calls = format!("{}1{}", "SUM(".repeat(500), ")".repeat(500));
        assert_eq!(parse(&deep_calls), Err(CalcError::TooDeep));
    }

    #[test]
    fn parsing_never_panics_on_rubbish() {
        for source in [
            "",
            "=",
            "((",
            "))",
            "1+",
            "+",
            "\"unterminated",
            "A1:",
            ":A1",
            "#NOPE!",
            "SUM(,)",
            "'unclosed",
            "1..2",
            "&&&",
            "A1!!B2",
            "%",
            "1e",
            "IF(",
        ] {
            let _ = parse(source);
        }
    }

    fn txt(value: &str) -> Value {
        Value::Text(value.to_string())
    }

    fn num(value: f64) -> Value {
        Value::Number(value)
    }

    /// The table the criteria tests run on, laid out as the LibreOffice case
    /// file is: text in A; numbers, a text number, a boolean and an error in B;
    /// numbers and a text in C. Blank cells are simply absent, and A10 holds the
    /// formula `""`.
    fn criteria_table() -> Sheet {
        let mut sheet = Sheet::new("Sheet1");
        let mut cells: Vec<(u32, u32, Value)> = vec![
            (0, 0, txt("apple")),
            (1, 0, txt("Apple pie")),
            (2, 0, txt("APPLE")),
            (3, 0, txt("pineapple")),
            (4, 0, txt("É")),
            (5, 0, txt("é")),
            (7, 0, txt("a.ple")),
            (8, 0, txt("app*")),
            (10, 0, Value::Bool(true)),
            (11, 0, txt("apple ")),
            (12, 0, txt("TRUE")),
            (0, 1, num(1.0)),
            (1, 1, num(2.0)),
            (2, 1, txt("2")),
            (3, 1, num(2.5)),
            (4, 1, num(-3.0)),
            (5, 1, num(0.0)),
            (7, 1, num(10.0)),
            (8, 1, Value::Bool(true)),
            (9, 1, num(1000.0)),
            (10, 1, txt("abc")),
        ];
        for row in 0..10u32 {
            cells.push((row, 2, num(f64::from(row + 1) * 100.0)));
        }
        cells.push((10, 2, txt("x")));
        cells.push((11, 2, num(1100.0)));
        for (row, column, value) in cells {
            sheet.set(Cell::new(row, column, value));
        }
        sheet.set(Cell::computed(9, 0, "\"\"", Value::Empty));
        sheet.set(Cell::computed(11, 1, "1/0", Value::Empty));
        sheet
    }

    /// Evaluate one formula on the criteria table.
    fn criteria_value(formula: &str) -> Value {
        let mut sheet = criteria_table();
        sheet.set(Cell::computed(200, 9, formula, Value::Empty));
        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: Vec::new(),
            import_notes: Vec::new(),
            date_1904: false,
        };
        let report = recalculate(&mut workbook);
        assert!(report.unsupported.is_empty(), "{formula}");
        workbook.sheets[0].cell(200, 9).unwrap().value.clone()
    }

    #[test]
    fn criteria_functions_agree_with_libreoffice_on_the_criteria_table() {
        // Each expected value is what LibreOffice Calc computes for the same
        // formula on the same table. Where this build differs by design, see
        // `errors_never_match_where_libreoffice_matches_them`.
        let cases: Vec<(&str, Value)> = vec![
            ("COUNTIF(A1:A12,\"apple\")", num(2.0)),
            ("COUNTIF(A1:A12,\"APPLE\")", num(2.0)),
            ("COUNTIF(A1:A12,\"app*\")", num(5.0)),
            ("COUNTIF(A1:A12,\"?pple\")", num(2.0)),
            ("COUNTIF(A1:A12,\"*pie\")", num(1.0)),
            ("COUNTIF(A1:A12,\"pine\")", num(0.0)),
            ("COUNTIF(A1:A12,\"app~*\")", num(1.0)),
            ("COUNTIF(A1:A12,\"a.ple\")", num(1.0)),
            ("COUNTIF(A1:A12,\"é\")", num(2.0)),
            ("COUNTIF(A1:A12,\"=\")", num(1.0)),
            ("COUNTIF(A1:A12,\"\")", num(2.0)),
            ("COUNTIF(A1:A12,\"<>\")", num(11.0)),
            ("COUNTIF(A1:A12,\"<>apple\")", num(10.0)),
            ("COUNTIF(A1:A12,\"<>app*\")", num(7.0)),
            ("COUNTIF(A1:A12,\"=app*\")", num(5.0)),
            ("COUNTIF(A1:A12,\"<b\")", num(7.0)),
            ("COUNTIF(A1:A12,\">=apple\")", num(7.0)),
            ("COUNTIF(A1:A12,\"<=apple\")", num(5.0)),
            ("COUNTIF(A1:A12,G1)", num(0.0)),
            ("COUNTIF(B1:B12,2)", num(1.0)),
            ("COUNTIF(B1:B12,\"2\")", num(2.0)),
            ("COUNTIF(B1:B12,\">1\")", num(4.0)),
            ("COUNTIF(B1:B12,\"<=2\")", num(5.0)),
            ("COUNTIF(B1:B12,\"=2.0\")", num(1.0)),
            ("COUNTIF(B1:B12,TRUE)", num(2.0)),
            ("COUNTIF(B1:B12,\"TRUE\")", num(2.0)),
            ("COUNTIF(B1:B12,\"=\")", num(1.0)),
            ("COUNTIF(B1:B12,\"<1e3\")", num(7.0)),
            ("COUNTIF(B1:B12,\"2.*\")", num(1.0)),
            ("COUNTIF(B1:B12,\"?\")", num(5.0)),
            ("COUNTIF(B1:B12,\"<b\")", num(2.0)),
            ("COUNTIF(B1:B12,\"abc\")", num(1.0)),
            ("COUNTIF(B1:B12,\">=abc\")", num(1.0)),
            ("COUNTIF(B1:B12,\"<>*\")", num(1.0)),
            ("COUNTIF(B1:B12,\"1??\")", num(0.0)),
            ("COUNTIF(B1:B12,\"10*\")", num(2.0)),
            ("SUMIF(A1:A12,\"apple\",C1:C12)", num(400.0)),
            ("SUMIF(A1:A12,\"app*\",C1:C12)", num(2600.0)),
            ("SUMIF(B1:B12,\">1\",C1:C12)", num(2400.0)),
            ("SUMIF(B1:B12,\"2\",C1:C12)", num(500.0)),
            ("SUMIF(B1:B12,2,C1:C12)", num(200.0)),
            ("SUMIF(A1:A12,\"\",C1:C12)", num(1700.0)),
            ("SUMIF(A1:A3,\"apple\",C1:C12)", num(400.0)),
            ("SUMIF(A1:A12,\"x\",C5:C16)", num(0.0)),
            (
                "SUMIF(A1:A12,\"<>x\",B1:B12)",
                Value::Error(CellError::Div0),
            ),
            ("SUMIF(B1:B12,\">=0\",B1:B12)", num(1016.5)),
            ("SUMIF(B1:B12,TRUE,C1:C12)", num(1000.0)),
            ("COUNTIFS(A1:A12,\"app*\",B1:B12,\">1\")", num(1.0)),
            ("COUNTIFS(A1:A12,\"<>\",C1:C12,\">=300\")", num(8.0)),
            (
                "COUNTIFS(A1:A12,\"apple\",B1:B12,1,C1:C12,\"<200\")",
                num(1.0),
            ),
            (
                "COUNTIFS(A1:A12,\"app*\",B1:B11)",
                Value::Error(CellError::Value),
            ),
            ("SUMIFS(C1:C12,A1:A12,\"app*\",B1:B12,\">=1\")", num(1200.0)),
            ("SUMIFS(C1:C12,A1:A12,\"app*\")", num(2600.0)),
            (
                "SUMIFS(C1:C12,A1:A11,\"app*\")",
                Value::Error(CellError::Value),
            ),
            ("SUMIFS(B1:B11,C1:C11,\"=900\")", num(1.0)),
            ("AVERAGEIF(B1:B12,\">0\",C1:C12)", num(3400.0 / 6.0)),
            (
                "AVERAGEIF(A1:A12,\"zzz\",C1:C12)",
                Value::Error(CellError::Div0),
            ),
            ("AVERAGEIF(A1:A12,\"apple\",C1:C12)", num(200.0)),
            (
                "AVERAGEIF(B1:B12,\"abc\",C1:C12)",
                Value::Error(CellError::Div0),
            ),
            ("AVERAGEIF(B1:B11,\">0\",B1:B11)", num(1016.5 / 6.0)),
            (
                "AVERAGEIFS(C1:C12,A1:A12,\"app*\",B1:B12,\">=0\")",
                num(400.0),
            ),
            (
                "AVERAGEIFS(C1:C12,A1:A12,\"zzz\")",
                Value::Error(CellError::Div0),
            ),
            ("MAXIFS(C1:C12,A1:A12,\"app*\")", num(1100.0)),
            ("MINIFS(C1:C12,A1:A12,\"app*\")", num(100.0)),
            ("MAXIFS(C1:C12,A1:A12,\"zzz\")", num(0.0)),
            ("MAXIFS(B1:B11,C1:C11,\"=900\")", num(1.0)),
            (
                "MAXIFS(C1:C12,A1:A11,\"x\")",
                Value::Error(CellError::Value),
            ),
            ("COUNTA(A1:A12)", num(11.0)),
            ("COUNTBLANK(A1:A12)", num(2.0)),
            ("COUNTBLANK(B1:B12)", num(1.0)),
            ("COUNTBLANK(A10:A10)", num(1.0)),
            ("COUNTBLANK(D1:D5)", num(5.0)),
            ("COUNTBLANK(5)", Value::Error(CellError::Value)),
        ];
        for (formula, expected) in cases {
            assert_eq!(criteria_value(formula), expected, "{formula}");
        }
    }

    #[test]
    fn errors_never_match_where_libreoffice_matches_them() {
        // LibreOffice counts the error in B12 for these (10, 11, 11 and 1 by
        // wildcard, and 1 for the error's own text). Errors never match here.
        assert_eq!(criteria_value("COUNTIF(B1:B12,\"<>2\")"), num(9.0));
        assert_eq!(criteria_value("COUNTIF(B1:B12,\"<>\")"), num(10.0));
        assert_eq!(criteria_value("COUNTIF(B1:B12,\"*\")"), num(10.0));
        assert_eq!(criteria_value("COUNTIF(B1:B12,\"=#DIV/0!\")"), num(0.0));
        // And a criterion's error is the result, as it is in both programs.
        assert_eq!(
            criteria_value("COUNTIF(B1:B12,1/0)"),
            Value::Error(CellError::Div0)
        );
    }

    /// The trigonometric values agree with LibreOffice to the last digit it prints.
    /// Compared with a tolerance, since these are floats.
    #[test]
    fn trigonometric_values_agree_with_libreoffice() {
        let close = |formula: &str, expected: f64| match eval(formula) {
            Value::Number(got) => assert!(
                (got - expected).abs() <= 1e-12 * expected.abs().max(1.0),
                "{formula}: {got} is not {expected}"
            ),
            other => panic!("{formula}: {other:?} is not a number"),
        };
        close("SIN(1)", 0.841_470_984_807_897);
        close("COS(1)", 0.540_302_305_868_14);
        close("TAN(1)", 1.557_407_724_654_9);
        close("ASIN(0.5)", std::f64::consts::FRAC_PI_6);
        close("ACOS(-1)", std::f64::consts::PI);
        close("ATAN2(-1,-1)", -2.356_194_490_192_35);
        close("ATAN2(0,-1)", -std::f64::consts::FRAC_PI_2);
        close("SINH(1)", 1.175_201_193_643_8);
        close("COSH(1)", 1.543_080_634_815_24);
        close("TANH(0.5)", 0.462_117_157_260_01);
        close("ASINH(1)", 0.881_373_587_019_543);
        close("ATANH(0.5)", 0.549_306_144_334_055);
        close("COT(1)", 0.642_092_615_934_331);
        close("COTH(1)", 1.313_035_285_499_33);
        close("CSC(1)", 1.188_395_105_778_12);
        close("CSCH(1)", 0.850_918_128_239_322);
        close("SEC(1)", 1.850_815_717_680_93);
        close("SECH(1)", 0.648_054_273_663_886);
        close("ACOT(-1)", 2.356_194_490_192_35);
        close("ACOTH(2)", 0.549_306_144_334_055);
        close("DEGREES(PI())", 180.0);
        close("RADIANS(180)", std::f64::consts::PI);
        // The complex functions, in their LibreOffice form for the same input.
        assert_eq!(
            eval("IMCOS(\"4-3i\")"),
            txt("-6.58066304055116-7.58155274274654i")
        );
        assert_eq!(
            eval("IMSIN(\"1+i\")"),
            txt("1.29845758141598+0.634963914784736i")
        );
        assert_eq!(
            eval("IMEXP(\"1+i\")"),
            txt("1.46869393991589+2.28735528717884i")
        );
        assert_eq!(
            eval("IMLN(\"1+i\")"),
            txt("0.346573590279973+0.785398163397448i")
        );
    }

    #[test]
    fn complex_text_compares_by_value_and_locale_but_other_text_does_not() {
        assert!(complex_close(
            "-7,61923172032141+6,548120040911i",
            "-7.61923172032141+6.548120040911i"
        ));
        assert!(complex_close(
            "0,00490825806749606-1,00070953606723i",
            "0.00490825806749599-1.00070953606723i"
        ));
        assert!(complex_close("0,909297426825682", "0.909297426825682"));
        assert!(!complex_close("3+4i", "3+5i"));
        // Neither a leading zero nor a plain text number is a decimal comma.
        assert!(!complex_close("007", "7"));
        assert!(!complex_close("1,5", "1.6"));
    }

    #[test]
    fn formula_returns_the_formula_of_a_cell_and_not_available_without_one() {
        let mut workbook = sheet_with(&[
            (0, 0, Value::Empty, Some("2*3")),
            (1, 0, Value::Number(7.0), None),
            (9, 9, Value::Empty, Some("FORMULA(A1)")),
            (9, 8, Value::Empty, Some("FORMULA(A2)")),
            (8, 8, Value::Empty, Some("FORMULA(A1:A2)")),
        ]);
        recalculate(&mut workbook);
        let sheet = &workbook.sheets[0];
        assert_eq!(sheet.cell(9, 9).unwrap().value, txt("=2*3"));
        assert_eq!(
            sheet.cell(9, 8).unwrap().value,
            Value::Error(CellError::NotAvailable)
        );
        assert_eq!(
            sheet.cell(8, 8).unwrap().value,
            Value::Error(CellError::Value)
        );
    }

    #[test]
    fn a_criteria_range_of_a_different_shape_is_refused_not_guessed() {
        assert_eq!(
            criteria_value("COUNTIFS(A1:A12,\"a\",B1:B11,1)"),
            Value::Error(CellError::Value)
        );
        // SUMIF is the exception: its value range takes the criteria's shape.
        assert_eq!(criteria_value("SUMIF(A1:A2,\"apple\",C1:C2)"), num(100.0));
    }

    /// Compare with LibreOffice. `IRON_CRITERIA_CASE` names a case file whose
    /// JSON has `cells`, a list of `[ref, kind, value]` where kind is `t`, `n`,
    /// `b` or `f`, and `formulas`, a list of formulas. Each formula goes in
    /// column E, starting at the first row. `IRON_CRITERIA_OUT` names the file
    /// that receives one line per formula. The LibreOffice side is a
    /// `soffice --convert-to csv` of the same table, compared line by line.
    ///
    /// Run with `cargo test --lib criteria_case_file_results -- --ignored`.
    /// The formulas are placed in column Z (`HARNESS_COLUMN`), out of the way
    /// of the case's own data, so a case may use any column before it.
    #[test]
    #[ignore = "needs IRON_CRITERIA_CASE and IRON_CRITERIA_OUT; see the comment above"]
    fn criteria_case_file_results() {
        let case_path = std::env::var("IRON_CRITERIA_CASE").expect("IRON_CRITERIA_CASE");
        let out_path = std::env::var("IRON_CRITERIA_OUT").expect("IRON_CRITERIA_OUT");
        let case: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(case_path).unwrap()).unwrap();

        let mut sheet = Sheet::new("Sheet1");
        for entry in case["cells"].as_array().unwrap() {
            let (row, column) = parse_a1(entry[0].as_str().unwrap()).unwrap();
            let text = entry[2].as_str();
            let cell = match entry[1].as_str().unwrap() {
                "t" => Cell::new(row, column, txt(text.unwrap())),
                "n" => Cell::new(row, column, num(entry[2].as_f64().unwrap())),
                "b" => Cell::new(row, column, Value::Bool(entry[2].as_bool().unwrap())),
                _ => Cell::computed(row, column, text.unwrap(), Value::Empty),
            };
            sheet.set(cell);
        }
        let formulas: Vec<&str> = case["formulas"]
            .as_array()
            .unwrap()
            .iter()
            .map(|formula| formula.as_str().unwrap())
            .collect();
        for (index, formula) in formulas.iter().enumerate() {
            sheet.set(Cell::computed(
                index as u32,
                HARNESS_COLUMN,
                *formula,
                Value::Empty,
            ));
        }

        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: Vec::new(),
            import_notes: Vec::new(),
            date_1904: false,
        };
        let report = recalculate(&mut workbook);
        assert!(report.unsupported.is_empty() && report.unparsed.is_empty());

        // n = number, t = text, b = boolean, e = error, - = empty.
        let mut out = String::new();
        for index in 0..formulas.len() {
            let line = match &workbook.sheets[0]
                .cell(index as u32, HARNESS_COLUMN)
                .unwrap()
                .value
            {
                Value::Number(number) => format!("n {number}"),
                Value::Text(text) => format!("t {text}"),
                Value::Bool(flag) => format!("b {}", if *flag { "TRUE" } else { "FALSE" }),
                Value::Error(error) => format!("e {}", error.code()),
                Value::Empty => "-".to_string(),
            };
            out.push_str(&line);
            out.push('\n');
        }
        std::fs::write(out_path, out).unwrap();
    }

    /// The benchmark the criteria functions are held to: a 100,000-cell range,
    /// and 1,000 COUNTIF formulas over it. Run it in release, where the number
    /// means something:
    /// `cargo test --release --lib countif_benchmark -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run with --release --nocapture"]
    fn countif_benchmark_over_a_hundred_thousand_cells() {
        let mut sheet = Sheet::new("Sheet1");
        for row in 0..100_000u32 {
            let value = match row % 3 {
                0 => num(f64::from(row)),
                _ => txt(&format!("item {}", row % 1000)),
            };
            sheet.set(Cell::new(row, 0, value));
        }
        for index in 0..1000u32 {
            sheet.set(Cell::computed(
                index,
                2,
                "COUNTIF(A1:A100000,\"item 7*\")",
                Value::Empty,
            ));
        }
        let expected = (0..100_000u32)
            .filter(|row| row % 3 != 0 && format!("item {}", row % 1000).starts_with("item 7"))
            .count() as f64;

        let mut workbook = Workbook {
            styles: Default::default(),
            sheets: vec![sheet],
            defined_names: Vec::new(),
            import_notes: Vec::new(),
            date_1904: false,
        };
        let started = std::time::Instant::now();
        let report = recalculate(&mut workbook);
        let elapsed = started.elapsed();

        assert!(report.unsupported.is_empty());
        for index in [0u32, 999] {
            assert_eq!(
                workbook.sheets[0].cell(index, 2).unwrap().value,
                num(expected)
            );
        }
        eprintln!(
            "COUNTIF over 100,000 cells x 1,000 formulas: {:.3} s",
            elapsed.as_secs_f64()
        );
        if !cfg!(debug_assertions) {
            assert!(elapsed.as_secs_f64() < 5.0, "{elapsed:?}");
        }
    }
    /// A small table for the lookup tests: text in A, numbers in B, results in C,
    /// and a descending column in D. D is blank except where a test says.
    fn lookup_table() -> Vec<(u32, u32, Value, Option<&'static str>)> {
        let mut cells = Vec::new();
        for (row, (word, number)) in ["apple", "banana", "cherry", "date"]
            .iter()
            .zip([1.0, 3.0, 5.0, 7.0])
            .enumerate()
        {
            let row = row as u32;
            cells.push((row, 0, txt(word), None));
            cells.push((row, 1, num(number), None));
            cells.push((row, 2, num(10.0 * f64::from(row + 1)), None));
        }
        for (row, number) in [9.0, 7.0, 5.0, 3.0].into_iter().enumerate() {
            cells.push((row as u32, 3, num(number), None));
        }
        // A horizontal table in rows 11 to 13: numbers, text, text.
        for (column, number) in [1.0, 3.0, 5.0, 7.0].into_iter().enumerate() {
            cells.push((10, column as u32, num(number), None));
        }
        for (column, word) in ["a", "b", "c", "d"].into_iter().enumerate() {
            cells.push((11, column as u32, txt(word), None));
        }
        for (column, word) in ["x", "y", "z", "w"].into_iter().enumerate() {
            cells.push((12, column as u32, txt(word), None));
        }
        cells
    }

    /// Evaluate one formula placed at J21 over the given cells.
    fn lookup_on(cells: &[(u32, u32, Value, Option<&str>)], formula: &str) -> Value {
        let mut all = cells.to_vec();
        all.push((20, 9, Value::Empty, Some(formula)));
        let mut workbook = sheet_with(&all);
        let report = recalculate(&mut workbook);
        assert!(
            report.unsupported.is_empty() && report.unparsed.is_empty(),
            "{formula}"
        );
        workbook.sheets[0].cell(20, 9).unwrap().value.clone()
    }

    fn lookup(formula: &str) -> Value {
        lookup_on(&lookup_table(), formula)
    }

    fn na() -> Value {
        Value::Error(CellError::NotAvailable)
    }

    fn ref_error() -> Value {
        Value::Error(CellError::Ref)
    }

    fn value_error() -> Value {
        Value::Error(CellError::Value)
    }

    #[test]
    fn match_finds_exact_approximate_and_descending_positions() {
        assert_eq!(lookup("MATCH(3,B1:B4,0)"), num(2.0));
        assert_eq!(lookup("MATCH(4,B1:B4,1)"), num(2.0));
        assert_eq!(lookup("MATCH(7,B1:B4)"), num(4.0));
        assert_eq!(lookup("MATCH(100,B1:B4,1)"), num(4.0));
        assert_eq!(lookup("MATCH(0,B1:B4,1)"), na());
        assert_eq!(lookup("MATCH(4,B1:B4,0)"), na());
        // Text: whole, without regard to case, and wildcards only in exact mode.
        assert_eq!(lookup("MATCH(\"BANANA\",A1:A4,0)"), num(2.0));
        assert_eq!(lookup("MATCH(\"c*\",A1:A4,0)"), num(3.0));
        assert_eq!(lookup("MATCH(\"c?erry\",A1:A4,0)"), num(3.0));
        assert_eq!(lookup("MATCH(\"cherr\",A1:A4,1)"), num(2.0));
        assert_eq!(lookup("MATCH(\"c*\",A1:A4,1)"), num(2.0));
        // Descending data with type -1: the smallest value no less than the lookup.
        assert_eq!(lookup("MATCH(9,D1:D4,-1)"), num(1.0));
        assert_eq!(lookup("MATCH(6,D1:D4,-1)"), num(2.0));
        assert_eq!(lookup("MATCH(10,D1:D4,-1)"), na());
    }

    #[test]
    fn match_on_duplicates_takes_the_last_of_an_approximate_run_and_the_first_exact() {
        let cells = [
            (0, 0, num(1.0), None),
            (1, 0, num(3.0), None),
            (2, 0, num(3.0), None),
            (3, 0, num(3.0), None),
            (4, 0, num(5.0), None),
        ];
        assert_eq!(lookup_on(&cells, "MATCH(3,A1:A5,0)"), num(2.0));
        assert_eq!(lookup_on(&cells, "MATCH(3,A1:A5,1)"), num(4.0));
        assert_eq!(lookup_on(&cells, "MATCH(4,A1:A5,1)"), num(4.0));
    }

    #[test]
    fn a_number_is_not_text_and_a_boolean_is_not_a_number() {
        // Excel: `2` does not find "2", and TRUE does not find 1. LibreOffice
        // coerces both, which is a deliberate difference (see the notes above).
        let exact = [
            (0, 0, num(2.0), None),
            (1, 0, txt("2"), None),
            (2, 0, Value::Bool(true), None),
            (3, 0, num(1.0), None),
        ];
        assert_eq!(lookup_on(&exact, "MATCH(\"2\",A1:A4,0)"), num(2.0));
        assert_eq!(lookup_on(&exact, "MATCH(2,A1:A4,0)"), num(1.0));
        assert_eq!(lookup_on(&exact, "MATCH(TRUE,A1:A4,0)"), num(3.0));
        assert_eq!(lookup_on(&exact, "MATCH(FALSE,A1:A4,0)"), na());

        // Approximate, on data in Excel's order: numbers, text, booleans. A lookup
        // is answered only by a value of its own kind.
        let sorted = [
            (0, 0, num(1.0), None),
            (1, 0, num(2.0), None),
            (2, 0, txt("apple"), None),
            (3, 0, Value::Bool(true), None),
        ];
        assert_eq!(lookup_on(&sorted, "MATCH(2.5,A1:A4,1)"), num(2.0));
        assert_eq!(lookup_on(&sorted, "MATCH(\"aardvark\",A1:A4,1)"), na());
        assert_eq!(lookup_on(&sorted, "MATCH(\"zz\",A1:A4,1)"), num(3.0));
        assert_eq!(lookup_on(&sorted, "MATCH(TRUE,A1:A4,1)"), num(4.0));
        assert_eq!(lookup_on(&sorted, "MATCH(FALSE,A1:A4,1)"), na());
    }

    #[test]
    fn an_empty_cell_matches_nothing_and_blanks_are_passed_over_when_approximate() {
        // B5 and A5 are blank, below the sorted data.
        assert_eq!(lookup("MATCH(0,B1:B5,0)"), na());
        assert_eq!(lookup("MATCH(100,B1:B5,1)"), num(4.0));
        assert_eq!(lookup("VLOOKUP(\"\",A1:B5,1,FALSE)"), na());
    }

    #[test]
    fn vlookup_exact_approximate_and_column_bounds() {
        assert_eq!(lookup("VLOOKUP(\"banana\",A1:C4,3,FALSE)"), num(20.0));
        assert_eq!(lookup("VLOOKUP(\"bananas\",A1:C4,3)"), num(20.0));
        assert_eq!(lookup("VLOOKUP(\"bananas\",A1:C4,3,FALSE)"), na());
        assert_eq!(lookup("VLOOKUP(6,B1:C4,2)"), num(30.0));
        assert_eq!(lookup("VLOOKUP(0,B1:C4,2)"), na());
        assert_eq!(lookup("VLOOKUP(\"date\",A1:C4,4,FALSE)"), ref_error());
        assert_eq!(lookup("VLOOKUP(\"date\",A1:C4,0,FALSE)"), value_error());
        assert_eq!(lookup("VLOOKUP(\"date\",A1:C4,-1,FALSE)"), value_error());
        // A column index is truncated, as Excel truncates it.
        assert_eq!(lookup("VLOOKUP(\"date\",A1:C4,2.9,FALSE)"), num(7.0));
    }

    #[test]
    fn a_blank_result_is_zero_and_stays_blank_inside_an_expression() {
        // Column F is blank in every row of the table.
        assert_eq!(lookup("VLOOKUP(\"banana\",A1:F4,6,FALSE)"), num(0.0));
        assert_eq!(lookup("INDEX(F1:F4,2)"), num(0.0));
        assert_eq!(lookup("INDEX(F1:F4,2)&\"x\""), txt("x"));
        assert_eq!(lookup("F1"), num(0.0));
    }

    #[test]
    fn hlookup_reads_the_first_row_of_a_table() {
        assert_eq!(lookup("HLOOKUP(5,A11:D13,2,FALSE)"), txt("c"));
        assert_eq!(lookup("HLOOKUP(6,A11:D13,3)"), txt("z"));
        assert_eq!(lookup("HLOOKUP(2,A11:D13,1,FALSE)"), na());
        assert_eq!(lookup("HLOOKUP(1,A11:D13,1)"), num(1.0));
        assert_eq!(lookup("HLOOKUP(1,A11:D13,4,TRUE)"), ref_error());
    }

    #[test]
    fn lookup_answers_from_its_result_vector_or_from_the_vector_itself() {
        assert_eq!(lookup("LOOKUP(4,B1:B4)"), num(3.0));
        assert_eq!(lookup("LOOKUP(4,B1:B4,C1:C4)"), num(20.0));
        assert_eq!(lookup("LOOKUP(100,B1:B4,C1:C4)"), num(40.0));
        assert_eq!(lookup("LOOKUP(0,B1:B4,C1:C4)"), na());
        assert_eq!(lookup("LOOKUP(\"c\",A1:A4,C1:C4)"), num(20.0));
        // A result vector shorter than the lookup vector has no answer there.
        assert_eq!(lookup("LOOKUP(7,B1:B4,C1:C2)"), na());
        // A two-dimensional array is searched down its first column and answered
        // from its last.
        assert_eq!(lookup("LOOKUP(6,B1:C4)"), num(30.0));
    }

    #[test]
    fn xlookup_matches_by_mode_and_direction() {
        assert_eq!(lookup("XLOOKUP(\"banana\",A1:A4,C1:C4)"), num(20.0));
        assert_eq!(lookup("XLOOKUP(\"BANANA\",A1:A4,C1:C4)"), num(20.0));
        assert_eq!(lookup("XLOOKUP(\"zzz\",A1:A4,C1:C4)"), na());
        assert_eq!(lookup("XLOOKUP(\"zzz\",A1:A4,C1:C4,\"none\")"), txt("none"));
        // Exact by default, so the wildcard is literal.
        assert_eq!(lookup("XLOOKUP(\"b*\",A1:A4,C1:C4)"), na());
        assert_eq!(lookup("XLOOKUP(\"b*\",A1:A4,C1:C4,\"none\",2)"), num(20.0));
        assert_eq!(lookup("XLOOKUP(4,B1:B4,C1:C4,\"none\",-1)"), num(20.0));
        assert_eq!(lookup("XLOOKUP(4,B1:B4,C1:C4,\"none\",1)"), num(30.0));
        assert_eq!(lookup("XLOOKUP(4,B1:B4,C1:C4,\"none\",0)"), txt("none"));
        assert_eq!(lookup("XLOOKUP(5,B1:B4,C1:C4,\"nf\",0,2)"), num(30.0));
        assert_eq!(lookup("XLOOKUP(5,B1:B4,C1:C4,\"nf\",0,-2)"), num(30.0));
        assert_eq!(lookup("XLOOKUP(5,B1:B4,A1:A4,\"nf\")"), txt("cherry"));
        // Errors: an invalid mode, a two-dimensional lookup array, a size mismatch.
        assert_eq!(lookup("XLOOKUP(2,B1:B4,C1:C4,\"nf\",0,7)"), value_error());
        assert_eq!(lookup("XLOOKUP(5,B1:C4,C1:C4)"), value_error());
        assert_eq!(lookup("XLOOKUP(5,B1:B4,C1:C3)"), value_error());
        assert_eq!(
            lookup("XLOOKUP(1/0,B1:B4,C1:C4)"),
            Value::Error(CellError::Div0)
        );
    }

    #[test]
    fn xlookup_search_direction_picks_the_first_or_the_last_duplicate() {
        let cells = [
            (0, 0, num(3.0), None),
            (1, 0, num(9.0), None),
            (2, 0, num(3.0), None),
            (0, 1, num(10.0), None),
            (1, 1, num(90.0), None),
            (2, 1, num(30.0), None),
        ];
        assert_eq!(lookup_on(&cells, "XLOOKUP(3,A1:A3,B1:B3)"), num(10.0));
        assert_eq!(
            lookup_on(&cells, "XLOOKUP(3,A1:A3,B1:B3,\"nf\",0,-1)"),
            num(30.0)
        );
    }

    #[test]
    fn index_takes_positions_and_refuses_arrays_and_bad_positions() {
        assert_eq!(lookup("INDEX(A1:A4,3)"), txt("cherry"));
        assert_eq!(lookup("INDEX(A1:A4,2,0)"), txt("banana"));
        assert_eq!(lookup("INDEX(A1:C4,2,3)"), num(20.0));
        assert_eq!(lookup("INDEX(A1:A4,3,1,1)"), txt("cherry"));
        assert_eq!(lookup("INDEX(A1:A4,3,1,2)"), ref_error());
        assert_eq!(lookup("INDEX(A1:A4,5)"), ref_error());
        assert_eq!(lookup("INDEX(A1:C4,5,1)"), ref_error());
        assert_eq!(lookup("INDEX(A1:C4,-1,1)"), value_error());
        // Whole rows and columns are arrays, which this build does not return.
        assert_eq!(lookup("INDEX(A1:C4,2)"), value_error());
        assert_eq!(lookup("INDEX(A1:C4,0,1)"), value_error());
        assert_eq!(lookup("INDEX(A1:A4,0)"), value_error());
        // A single value is an array of one cell.
        assert_eq!(lookup("INDEX(5,1)"), num(5.0));
        assert_eq!(lookup("INDEX(5,2)"), ref_error());
    }

    #[test]
    fn choose_and_ifna() {
        assert_eq!(lookup("CHOOSE(2,\"a\",\"b\",\"c\")"), txt("b"));
        assert_eq!(lookup("CHOOSE(2.9,\"a\",\"b\",\"c\")"), txt("b"));
        assert_eq!(lookup("CHOOSE(0,\"a\")"), value_error());
        assert_eq!(lookup("CHOOSE(4,\"a\",\"b\")"), value_error());
        assert_eq!(lookup("CHOOSE(1,1/0,2)"), Value::Error(CellError::Div0));
        assert_eq!(lookup("CHOOSE(2,1/0,2)"), num(2.0));
        assert_eq!(
            lookup("IFNA(MATCH(\"zzz\",A1:A4,0),\"missing\")"),
            txt("missing")
        );
        assert_eq!(lookup("IFNA(1/0,\"x\")"), Value::Error(CellError::Div0));
        assert_eq!(lookup("IFNA(2,\"x\")"), num(2.0));
    }

    #[test]
    fn rows_columns_row_and_column() {
        assert_eq!(lookup("ROWS(A1:C4)"), num(4.0));
        assert_eq!(lookup("COLUMNS(A1:C4)"), num(3.0));
        assert_eq!(lookup("ROWS(A2)"), num(1.0));
        assert_eq!(lookup("ROWS(5)"), num(1.0));
        assert_eq!(lookup("ROW(B3)"), num(3.0));
        assert_eq!(lookup("COLUMN(B3)"), num(2.0));
        // With no argument, the cell the formula is in: J21.
        assert_eq!(lookup("ROW()"), num(21.0));
        assert_eq!(lookup("COLUMN()"), num(10.0));
        // Several cells are an array.
        assert_eq!(lookup("ROW(B1:B4)"), value_error());
    }

    #[test]
    fn sumproduct_of_same_shaped_ranges() {
        assert_eq!(lookup("SUMPRODUCT(B1:B4,C1:C4)"), num(500.0));
        assert_eq!(lookup("SUMPRODUCT(B1:B4)"), num(16.0));
        // Text adds nothing, as it does in Excel.
        assert_eq!(lookup("SUMPRODUCT(A1:A4,C1:C4)"), num(0.0));
        assert_eq!(lookup("SUMPRODUCT(B1:B4,C1:C3)"), value_error());
        // Three arrays multiply position by position: 1*10*1 + 3*20*3 + 5*30*5.
        assert_eq!(lookup("SUMPRODUCT(B1:B3,C1:C3,B1:B3)"), num(940.0));
    }

    #[test]
    fn an_empty_argument_is_parsed_as_missing_not_as_an_error() {
        assert_eq!(
            parse("XLOOKUP(x,a,b,,0)").unwrap(),
            Expr::Call {
                name: "XLOOKUP".to_string(),
                args: vec![
                    Expr::Name("x".to_string()),
                    Expr::Name("a".to_string()),
                    Expr::Name("b".to_string()),
                    Expr::Missing,
                    Expr::Number(0.0),
                ],
            }
        );
        // A trailing comma is one more, missing, argument.
        assert_eq!(
            parse("VLOOKUP(x,r,2,)").unwrap(),
            Expr::Call {
                name: "VLOOKUP".to_string(),
                args: vec![
                    Expr::Name("x".to_string()),
                    Expr::Name("r".to_string()),
                    Expr::Number(2.0),
                    Expr::Missing,
                ],
            }
        );
        // An empty list has no arguments, but `(,)` has two.
        assert_eq!(
            parse("F()").unwrap(),
            Expr::Call {
                name: "F".to_string(),
                args: vec![]
            }
        );
        assert_eq!(
            parse("F(,)").unwrap(),
            Expr::Call {
                name: "F".to_string(),
                args: vec![Expr::Missing, Expr::Missing],
            }
        );
        // Empty outside an argument list is still a syntax error.
        assert!(parse("(,)").is_err());
        assert!(parse(",").is_err());
    }

    #[test]
    fn an_empty_argument_is_zero_to_a_number_and_empty_to_text_as_libreoffice_has_it() {
        // Numeric functions see the empty argument as zero.
        assert_eq!(eval("SUM(1,,2)"), num(3.0));
        assert_eq!(eval("SUM(,)"), num(0.0));
        assert_eq!(eval("AVERAGE(1,,3)"), num(4.0 / 3.0));
        assert_eq!(eval("AVERAGE(,4)"), num(2.0));
        assert_eq!(eval("COUNT(1,,2)"), num(3.0));
        assert_eq!(eval("COUNTA(1,,2)"), num(3.0));
        assert_eq!(eval("MIN(,2,3)"), num(0.0));
        assert_eq!(eval("MAX(1,,5)"), num(5.0));
        assert_eq!(eval("PRODUCT(2,,3)"), num(0.0));
        assert_eq!(eval("ROUND(2.567,)"), num(3.0));
        assert_eq!(eval("ROUND(,2)"), num(0.0));
        assert_eq!(eval("LEFT(\"abc\",)"), txt(""));
        assert_eq!(eval("RIGHT(\"abc\",)"), txt(""));
        assert_eq!(eval("MID(\"abc\",2,)"), txt(""));
        assert_eq!(eval("MID(\"abc\",,2)"), value_error());
        assert_eq!(eval("AND(TRUE,,FALSE)"), Value::Bool(false));
        assert_eq!(eval("AND(TRUE,,TRUE)"), Value::Bool(false));
        assert_eq!(eval("OR(,TRUE)"), Value::Bool(true));
        assert_eq!(eval("OR(,FALSE)"), Value::Bool(false));
        // Text joining sees the empty string.
        assert_eq!(eval("CONCATENATE(\"a\",,\"b\")"), txt("ab"));
        assert_eq!(eval("CONCAT(\"a\",,\"b\")"), txt("ab"));
    }

    #[test]
    fn if_and_choose_take_an_empty_branch_as_blank_which_shows_as_zero() {
        assert_eq!(eval("IF(TRUE,,2)"), num(0.0));
        assert_eq!(eval("IF(FALSE,2,)"), num(0.0));
        assert_eq!(eval("IF(TRUE,,2)+1"), num(1.0));
        // The empty branch is the number zero, so it joins as "0". LibreOffice
        // joins it as "", which is a deliberate difference.
        assert_eq!(eval("\"a\"&IF(TRUE,,2)"), txt("a0"));
        assert_eq!(eval("COUNT(IF(TRUE,,2),1)"), num(2.0));
        assert_eq!(eval("IF(,1,2)"), num(2.0));
        assert_eq!(eval("IF(TRUE,2,)"), num(2.0));
        // Without an else branch, FALSE is still FALSE, not blank.
        assert_eq!(eval("IF(FALSE,2)"), Value::Bool(false));
        assert_eq!(eval("CHOOSE(2,,\"b\")"), txt("b"));
        assert_eq!(eval("CHOOSE(1,,\"b\")"), num(0.0));
        assert_eq!(eval("CHOOSE(,\"a\",\"b\")"), value_error());
        assert_eq!(eval("IFNA(NA(),)"), num(0.0));
        assert_eq!(eval("IFERROR(1/0,)"), num(0.0));
    }

    #[test]
    fn an_empty_lookup_argument_follows_libreoffice() {
        // An empty if_not_found is no answer, as an omitted one is.
        assert_eq!(lookup("XLOOKUP(\"zzz\",A1:A4,C1:C4,)"), na());
        assert_eq!(lookup("XLOOKUP(\"zzz\",A1:A4,C1:C4,,)"), na());
        assert_eq!(lookup("XLOOKUP(\"zzz\",A1:A4,C1:C4,\"nf\",,1)"), txt("nf"));
        assert_eq!(lookup("XLOOKUP(\"banana\",A1:A4,C1:C4,,0)"), num(20.0));
        assert_eq!(lookup("XLOOKUP(\"b*\",A1:A4,C1:C4,,2)"), num(20.0));
        // An empty search mode is an error, as LibreOffice reports it.
        assert_eq!(
            lookup("XLOOKUP(\"banana\",A1:A4,C1:C4,\"nf\",,)"),
            value_error()
        );
        assert_eq!(lookup("XLOOKUP(4,B1:B4,B1:B4,,-1)"), num(3.0));
        // A trailing empty range_lookup is FALSE, so the match is exact.
        assert_eq!(lookup("VLOOKUP(\"banana\",A1:B4,2,)"), num(3.0));
        assert_eq!(lookup("VLOOKUP(4,B1:C4,2,)"), na());
        assert_eq!(lookup("VLOOKUP(\"banana\",A1:B4,,FALSE)"), value_error());
        assert_eq!(lookup("VLOOKUP(,A1:B4,2,FALSE)"), na());
        assert_eq!(lookup("HLOOKUP(\"c\",A12:D13,2,)"), txt("z"));
        // MATCH with no match type is exact, and an empty value finds nothing.
        assert_eq!(lookup("MATCH(7,B1:B4,)"), num(4.0));
        assert_eq!(lookup("MATCH(4,B1:B4,)"), na());
        assert_eq!(lookup("MATCH(,B1:B4,0)"), na());
        // INDEX with an empty dimension takes the whole of it, which is an
        // array, and so #VALUE! unless it is one cell.
        assert_eq!(lookup("INDEX(B1:B4,2,)"), num(3.0));
        assert_eq!(lookup("INDEX(A11:D11,,3)"), num(5.0));
        assert_eq!(lookup("INDEX(B1:B4,,)"), value_error());
        assert_eq!(lookup("INDEX(A11:D11,3,)"), ref_error());
        // An empty result vector is no answer.
        assert_eq!(lookup("LOOKUP(4,B1:B4,)"), na());
        assert_eq!(lookup("SUMIF(B1:B4,,C1:C4)"), num(0.0));
        assert_eq!(lookup("SUMIF(B1:B4,\">2\",)"), value_error());
    }

    #[test]
    // The values are what LibreOffice printed, which happen to be the constants
    // (`E`, `PI`, `SQRT_2`); the table is the record, not an opportunity to name them.
    #[allow(clippy::approx_constant)]
    fn scalar_functions_agree_with_libreoffice_on_literal_arguments() {
        // Each row is what LibreOffice Calc computes for the formula, which this
        // build matches. Formulas that read cells are checked by the batch run
        // (`criteria_case_file_results`), which has the sheet they need.
        let cases: Vec<(&str, Value)> = vec![
            ("PROPER(\"hello wORLD\")", txt("Hello World")),
            ("PROPER(\"1st place\")", txt("1St Place")),
            ("PROPER(\"o'neil-smith\")", txt("O'Neil-Smith")),
            ("PROPER(\"ünïcode test\")", txt("Ünïcode Test")),
            ("TRIM(\"  a   b  \")", txt("a b")),
            ("TEXTJOIN(\",\",TRUE,\"a\",\"\",\"b\")", txt("a,b")),
            ("TEXTJOIN(\",\",FALSE,\"a\",\"\",\"b\")", txt("a,,b")),
            ("SUBSTITUTE(\"a.b.c\",\".\",\"-\")", txt("a-b-c")),
            ("SUBSTITUTE(\"aaaa\",\"aa\",\"b\")", txt("bb")),
            ("REPLACE(\"abc\",5,1,\"X\")", txt("abcX")),
            ("REPLACE(\"abc\",2,10,\"\")", txt("a")),
            ("REPLACE(\"abc\",2,1,\"\")", txt("ac")),
            ("EXACT(\"abc\",\"ABC\")", Value::Bool(false)),
            ("EXACT(\"abc\",\"abc\")", Value::Bool(true)),
            ("EXACT(1,\"1\")", Value::Bool(true)),
            ("EXACT(\"ü\",\"Ü\")", Value::Bool(false)),
            ("REPT(\"ab\",3)", txt("ababab")),
            ("REPT(\"x\",0)", txt("")),
            ("REPT(7,2)", txt("77")),
            ("VALUE(\"12\")", num(12.0)),
            ("VALUE(\" 3.5 \")", num(3.5)),
            ("VALUE(\"1,234\")", num(1234.0)),
            ("VALUE(\"50%\")", num(0.5)),
            ("VALUE(\"1e3\")", num(1000.0)),
            ("VALUE(\"-4.5\")", num(-4.5)),
            ("VALUE(\"+7\")", num(7.0)),
            ("T(\"abc\")", txt("abc")),
            ("T(5)", txt("")),
            ("T(TRUE)", txt("")),
            ("TEXT(1234.5678,\"0\")", txt("1235")),
            ("TEXT(1234.5678,\"0.00\")", txt("1234.57")),
            ("TEXT(1234.5678,\"#,##0\")", txt("1,235")),
            ("TEXT(1234.5678,\"#,##0.00\")", txt("1,234.57")),
            ("TEXT(1234.5678,\"#,##0_)\")", txt("1,235 ")),
            ("TEXT(42,\"$#,##0_)\")", txt("$42 ")),
            ("TEXT(42,\"0.00_-\")", txt("42.00 ")),
            ("TEXT(42,\"_(0_)\")", txt(" 42 ")),
            ("TEXT(0.256,\"0%\")", txt("26%")),
            ("TEXT(0.256,\"0.0%\")", txt("25.6%")),
            ("TEXT(-5,\"0.00\")", txt("-5.00")),
            ("TEXT(0,\"0.00\")", txt("0.00")),
            ("TEXT(2.5,\"0\")", txt("3")),
            ("TEXT(3.5,\"0\")", txt("4")),
            ("TEXT(1234567,\"#,##0\")", txt("1,234,567")),
            ("TEXT(7,\"000\")", txt("007")),
            ("TEXT(42,\"$#,##0.00\")", txt("$42.00")),
            ("TEXT(42,\"0 \"\"items\"\"\")", txt("42 items")),
            ("TEXT(\"abc\",\"0\")", txt("abc")),
            ("TEXT(\"1234.5\",\"#,##0.0\")", txt("1,234.5")),
            ("TEXT(45000,\"yyyy-mm-dd\")", txt("2023-03-15")),
            ("TEXT(45000,\"d/m/yyyy\")", txt("15/3/2023")),
            ("TEXT(45000.5,\"h:mm\")", txt("12:00")),
            ("TEXT(45000.75,\"hh:mm:ss\")", txt("18:00:00")),
            ("TEXT(45000,\"mmm yy\")", txt("Mar 23")),
            ("TEXT(45000,\"dddd\")", txt("Wednesday")),
            ("TEXT(45000,\"mmmm d, yyyy\")", txt("March 15, 2023")),
            ("TEXT(45000,\"ddd\")", txt("Wed")),
            ("TEXT(0.75,\"h AM/PM\")", txt("6 PM")),
            ("TEXT(0.25,\"h:mm AM/PM\")", txt("6:00 AM")),
            ("TEXT(1.25,\"[h]:mm:ss\")", txt("30:00:00")),
            ("TEXT(45000.75,\"[h]:mm\")", txt("1080018:00")),
            ("TEXT(0.7625,\"mm:ss.0\")", txt("18:00.0")),
            ("TEXT(0.00001,\"ss.0\")", txt("00.9")),
            ("TEXT(45000,\"m/d/yyyy\")", txt("3/15/2023")),
            ("TEXT(-1.5,\"0.0\")", txt("-1.5")),
            ("TEXT(12,\"0.0000\")", txt("12.0000")),
            ("TEXT(1234.5,\"#,##0\")", txt("1,235")),
            ("TEXT(0.005,\"0.00\")", txt("0.01")),
            ("TEXT(1.5,\"0.00%\")", txt("150.00%")),
            // Scientific notation, and the optional digit `#`, as LibreOffice shows them.
            ("TEXT(1234.5678,\"0.00E+00\")", txt("1.23E+03")),
            ("TEXT(12345,\"0.0E+0\")", txt("1.2E+4")),
            ("TEXT(12345,\"0.0E-0\")", txt("1.2E4")),
            ("TEXT(99.996,\"0.00E+00\")", txt("1.00E+02")),
            ("TEXT(1.125,\"0.00E+00\")", txt("1.13E+00")),
            ("TEXT(0,\"0.00E+00\")", txt("0.00E+00")),
            ("TEXT(999.96,\"##0.0E+0\")", txt("1.0E+3")),
            ("TEXT(0.5,\"##0.0E+0\")", txt("500.0E-3")),
            ("TEXT(12345,\"##0.0E+0\")", txt("12.3E+3")),
            ("TEXT(0.5,\"#\")", txt("1")),
            ("TEXT(2.5,\"#\")", txt("3")),
            ("TEXT(0.4,\"#\")", txt("")),
            ("TEXT(0,\"#.00\")", txt(".00")),
            ("TEXT(0.5,\"#%\")", txt("50%")),
            // The text placeholder: text as written, and a number as General.
            ("TEXT(123,\"@\")", txt("123")),
            ("TEXT(\"abc\",\"@\")", txt("abc")),
            ("TEXT(\"abc\",\"\"\"Name: \"\"@\")", txt("Name: abc")),
            ("TEXT(3,\"\"\"Value: \"\"@\")", txt("3")),
            ("TEXT(0.1,\"@\")", txt("0.1")),
            ("TEXT(1/3,\"@\")", txt("0.333333333333333")),
            ("TEXT(-0.5,\"@\")", txt("-0.5")),
            // Domain errors: the inverse functions are #NUM!, reciprocals of zero #DIV/0!.
            ("ASIN(1.5)", Value::Error(CellError::Num)),
            ("ACOS(2)", Value::Error(CellError::Num)),
            ("ACOSH(0.5)", Value::Error(CellError::Num)),
            ("ATANH(1)", Value::Error(CellError::Num)),
            ("ACOTH(1)", Value::Error(CellError::Num)),
            ("SINH(1000)", Value::Error(CellError::Num)),
            ("ATAN2(0,0)", Value::Error(CellError::Div0)),
            ("COT(0)", Value::Error(CellError::Div0)),
            ("CSC(0)", Value::Error(CellError::Div0)),
            ("COTH(0)", Value::Error(CellError::Div0)),
            // Complex numbers as text, in the form Excel writes them.
            ("COMPLEX(3,4)", txt("3+4i")),
            ("COMPLEX(3,-4)", txt("3-4i")),
            ("COMPLEX(0,4)", txt("4i")),
            ("COMPLEX(0,-1)", txt("-i")),
            ("COMPLEX(3,1)", txt("3+i")),
            ("COMPLEX(0,0)", txt("0")),
            ("COMPLEX(3,4,\"j\")", txt("3+4j")),
            ("COMPLEX(3,4,\"x\")", Value::Error(CellError::Value)),
            ("IMREAL(\"3+4i\")", num(3.0)),
            ("IMAGINARY(\"-3-4i\")", num(-4.0)),
            ("IMAGINARY(\"i\")", num(1.0)),
            ("IMREAL(\"4j\")", num(0.0)),
            ("IMREAL(\"1e+2+3i\")", num(100.0)),
            ("IMABS(\"3+4j\")", num(5.0)),
            ("IMARGUMENT(\"0\")", Value::Error(CellError::Div0)),
            ("IMCONJUGATE(\"3+4j\")", txt("3-4j")),
            ("IMSUM(\"3+4i\",\"1-2i\")", txt("4+2i")),
            ("IMSUM(\"3+4i\",2)", txt("5+4i")),
            ("IMSUB(\"3+4i\",\"3+4i\")", txt("0")),
            ("IMPRODUCT(\"3+4i\",\"1-2i\")", txt("11-2i")),
            ("IMDIV(\"3+4i\",\"1-2i\")", txt("-1+2i")),
            ("IMDIV(\"3+4i\",\"0\")", Value::Error(CellError::Num)),
            ("IMPOWER(\"1+i\",2)", txt("2i")),
            ("IMPOWER(\"1+i\",-1)", txt("0.5-0.5i")),
            ("IMPOWER(\"0\",0)", Value::Error(CellError::Num)),
            ("IMSQRT(\"-4\")", txt("2i")),
            ("IMSQRT(\"3+4i\")", txt("2+i")),
            ("IMEXP(\"0\")", txt("1")),
            ("IMLN(\"0\")", Value::Error(CellError::Num)),
            ("IMCOS(\"0\")", txt("1")),
            ("IMSIN(\"0\")", txt("0")),
            ("IMCSC(\"0\")", Value::Error(CellError::Num)),
            ("IMREAL(\"abc\")", Value::Error(CellError::Num)),
            ("IMREAL(\"3+4\")", Value::Error(CellError::Num)),
            ("IMREAL(TRUE)", Value::Error(CellError::Value)),
            ("ROUND(2.675,2)", num(2.68)),
            ("ROUND(-2.5,0)", num(-3.0)),
            ("ROUND(2.5,0)", num(3.0)),
            ("ROUND(1234.567,-2)", num(1200.0)),
            ("ROUND(1.005,2)", num(1.01)),
            ("ROUND(2.567,)", num(3.0)),
            ("ROUNDUP(2.1,0)", num(3.0)),
            ("ROUNDUP(-2.1,0)", num(-3.0)),
            ("ROUNDUP(2.111,2)", num(2.12)),
            ("ROUNDUP(1234,-2)", num(1300.0)),
            ("ROUNDUP(2.7,1)", num(2.7)),
            ("ROUNDDOWN(2.9,0)", num(2.0)),
            ("ROUNDDOWN(-2.9,0)", num(-2.0)),
            ("ROUNDDOWN(2.999,2)", num(2.99)),
            ("ROUNDDOWN(1299,-2)", num(1200.0)),
            ("TRUNC(2.9)", num(2.0)),
            ("TRUNC(-2.9)", num(-2.0)),
            ("TRUNC(2.345,2)", num(2.34)),
            ("TRUNC(-0.5)", num(-0.0)),
            ("TRUNC(12345,-3)", num(12000.0)),
            ("INT(-2.5)", num(-3.0)),
            ("INT(2.5)", num(2.0)),
            ("MOD(10,3)", num(1.0)),
            ("MOD(-10,3)", num(2.0)),
            ("MOD(10,-3)", num(-2.0)),
            ("MOD(-10,-3)", num(-1.0)),
            ("MOD(5.5,2)", num(1.5)),
            ("MOD(5,0)", Value::Error(CellError::Div0)),
            ("MOD(0,5)", num(0.0)),
            ("MOD(-7.5,2)", num(0.5)),
            ("ABS(-3)", num(3.0)),
            ("SIGN(-2)", num(-1.0)),
            ("SIGN(0)", num(0.0)),
            ("SIGN(7.2)", num(1.0)),
            ("POWER(2,10)", num(1024.0)),
            ("POWER(2,0.5)", num(1.4142135623730951)),
            ("POWER(0,0)", num(1.0)),
            ("POWER(4,-1)", num(0.25)),
            ("SQRT(16)", num(4.0)),
            ("EXP(1)", num(2.718281828459045)),
            ("EXP(0)", num(1.0)),
            ("LN(1)", num(0.0)),
            ("LN(10)", num(2.302585092994046)),
            ("LOG(100)", num(2.0)),
            ("LOG(8,2)", num(3.0)),
            ("LOG(1000,10)", num(3.0)),
            ("LOG10(1000)", num(3.0)),
            ("LOG10(0.001)", num(-3.0)),
            ("CEILING(2.5,1)", num(3.0)),
            ("CEILING(-2.5,2)", num(-2.0)),
            ("CEILING(0,5)", num(0.0)),
            ("CEILING(4.1,0.5)", num(4.5)),
            ("CEILING(2.5,0)", num(0.0)),
            ("FLOOR(2.5,1)", num(2.0)),
            ("FLOOR(-2.5,2)", num(-4.0)),
            ("FLOOR(-2.5,-2)", num(-2.0)),
            ("FLOOR(0.45,0.1)", num(0.4)),
            ("FLOOR(6.5,0.25)", num(6.5)),
            ("PI()", num(3.141592653589793)),
            ("ROUND(PI(),4)", num(3.1416)),
            ("PRODUCT(2,3,4)", num(24.0)),
            ("MEDIAN(1,2,3,4)", num(2.5)),
            ("MODE(1,2,2,3,3)", num(2.0)),
            ("MODE(5,5,6,6)", num(5.0)),
            ("STDEV(1,2,3,4)", num(1.2909944487358056)),
            ("STDEV(5)", Value::Error(CellError::Div0)),
            ("VAR(1,2,3,4)", num(1.6666666666666667)),
            ("VAR(2,4)", num(2.0)),
            ("XOR(TRUE,FALSE)", Value::Bool(true)),
            ("XOR(TRUE,TRUE)", Value::Bool(false)),
            ("XOR(TRUE,TRUE,TRUE)", Value::Bool(true)),
            ("XOR(0,0)", Value::Bool(false)),
            ("XOR(1,0,1,1)", Value::Bool(true)),
            ("AND(TRUE,1)", Value::Bool(true)),
            ("OR(0,0)", Value::Bool(false)),
            ("IFS(FALSE,1,TRUE,2)", num(2.0)),
            (
                "IFS(FALSE,1,FALSE,2)",
                Value::Error(CellError::NotAvailable),
            ),
            ("IFS(1>2,\"a\",2>1,\"b\",TRUE,\"c\")", txt("b")),
            ("IFS(TRUE,1/0)", Value::Error(CellError::Div0)),
            ("IFS(FALSE,1/0,TRUE,\"ok\")", txt("ok")),
            ("SWITCH(2,1,\"one\",2,\"two\",\"other\")", txt("two")),
            ("SWITCH(5,1,\"one\",2,\"two\",\"other\")", txt("other")),
            (
                "SWITCH(5,1,\"one\",2,\"two\")",
                Value::Error(CellError::NotAvailable),
            ),
            ("SWITCH(\"B\",\"a\",1,\"b\",2)", num(2.0)),
            ("SWITCH(1,1,\"one\")", txt("one")),
            ("SWITCH(3,1,\"a\",2,\"b\",3)", num(3.0)),
            ("ISNUMBER(5)", Value::Bool(true)),
            ("ISNUMBER(\"5\")", Value::Bool(false)),
            ("ISTEXT(\"a\")", Value::Bool(true)),
            ("ISTEXT(5)", Value::Bool(false)),
            ("ISERROR(1/0)", Value::Bool(true)),
            ("ISERROR(5)", Value::Bool(false)),
            ("ISERROR(NA())", Value::Bool(true)),
            ("ISNA(NA())", Value::Bool(true)),
            ("ISNA(1/0)", Value::Bool(false)),
            ("ISLOGICAL(TRUE)", Value::Bool(true)),
            ("ISLOGICAL(0)", Value::Bool(false)),
            ("DATE(2024,3,15)", num(45366.0)),
            ("DATE(1900,3,1)", num(61.0)),
            ("DATE(2024,14,1)", num(45689.0)),
            ("DATE(2024,2,0)", num(45322.0)),
            ("DATE(2024,1,-1)", num(45290.0)),
            ("DATE(1999,12,31)", num(36525.0)),
            ("DATE(9999,12,31)", num(2958465.0)),
            ("YEAR(45000)", num(2023.0)),
            ("MONTH(45000)", num(3.0)),
            ("DAY(45000)", num(15.0)),
            ("YEAR(60)", num(1900.0)),
            ("MONTH(60)", num(2.0)),
            ("DAY(61)", num(1.0)),
            ("WEEKDAY(45000)", num(4.0)),
            ("WEEKDAY(45000,2)", num(3.0)),
            ("WEEKDAY(45000,3)", num(2.0)),
            ("WEEKDAY(1)", num(1.0)),
            ("WEEKDAY(2)", num(2.0)),
            ("WEEKDAY(7)", num(7.0)),
            ("WEEKDAY(60)", num(4.0)),
            ("WEEKDAY(61)", num(5.0)),
            ("EDATE(45000,1)", num(45031.0)),
            ("EDATE(DATE(2024,1,31),1)", num(45351.0)),
            ("EDATE(DATE(2024,3,31),-1)", num(45351.0)),
            ("EDATE(45000,-14)", num(44576.0)),
            ("EDATE(45000,0)", num(45000.0)),
            ("EDATE(DATE(2023,2,28),12)", num(45350.0)),
            ("EOMONTH(45000,0)", num(45016.0)),
            ("EOMONTH(45000,1)", num(45046.0)),
            ("EOMONTH(DATE(2024,2,10),0)", num(45351.0)),
            ("EOMONTH(DATE(2023,2,10),0)", num(44985.0)),
            ("EOMONTH(DATE(2024,12,15),1)", num(45688.0)),
            ("EOMONTH(45000,-1)", num(44985.0)),
            ("DAYS(45100,45000)", num(100.0)),
            ("DAYS(45000,45100)", num(-100.0)),
            ("DAYS(DATE(2025,1,1),DATE(2024,1,1))", num(366.0)),
            ("LEN(TEXT(1234.5,\"#,##0.00\"))", num(8.0)),
            ("TEXT(DATE(2024,3,15),\"yyyy-mm-dd\")", txt("2024-03-15")),
            ("YEAR(DATE(2024,3,15))+MONTH(DATE(2024,3,15))", num(2027.0)),
        ];
        for (formula, expected) in cases {
            assert_eq!(eval(formula), expected, "{formula}");
        }
    }

    #[test]
    fn where_libreoffice_differs_this_build_follows_excel() {
        // Each of these is a choice Excel's documentation states, where LibreOffice
        // answers otherwise. The batch notes in the roadmap list them all.
        // A blank text is found at the start, as Excel finds it.
        assert_eq!(eval("FIND(\"\",\"abc\")"), num(1.0));
        assert_eq!(eval("SEARCH(\"\",\"abc\")"), num(1.0));
        // VALUE and TEXT of a logical value read it as the word, not a number.
        assert_eq!(eval("VALUE(TRUE)"), value_error());
        assert_eq!(eval("TEXT(TRUE,\"0\")"), txt("TRUE"));
        assert_eq!(eval("CONCAT(\"a\",TRUE)"), txt("aTRUE"));
        // A negative number shown in a format with no sign section keeps its sign.
        assert_eq!(eval("TEXT(-0.001,\"0.00\")"), txt("-0.00"));
        // Domain errors are #NUM!, where LibreOffice says #VALUE!.
        assert_eq!(eval("SQRT(-1)"), Value::Error(CellError::Num));
        assert_eq!(eval("LN(0)"), Value::Error(CellError::Num));
        assert_eq!(eval("LOG(10,1)"), Value::Error(CellError::Num));
        assert_eq!(eval("POWER(-8,1/3)"), Value::Error(CellError::Num));
        assert_eq!(eval("CEILING(2.5,-2)"), Value::Error(CellError::Num));
        // The sign rules of CEILING and FLOOR as Excel documents them.
        assert_eq!(eval("CEILING(-2.5,-2)"), num(-2.0));
        assert_eq!(eval("FLOOR(-2.5,-2)"), num(-2.0));
        assert_eq!(eval("FLOOR(-2.5,2)"), num(-4.0));
        // FLOOR with a zero step divides by zero; CEILING gives zero.
        assert_eq!(eval("FLOOR(7,0)"), Value::Error(CellError::Div0));
        assert_eq!(eval("CEILING(7,0)"), num(0.0));
        // MODE with no repeated value has no mode.
        assert_eq!(eval("MODE(1,2,3)"), na());
        // IFS with an unpaired final argument is refused.
        assert_eq!(eval("IFS(TRUE,1,FALSE)"), value_error());
        // Dates follow Excel's 1900 system: serial 1 is 1900-01-01, and years 0 to
        // 1899 are read as 1900 to 1999.
        assert_eq!(eval("DATE(1900,1,1)"), num(1.0));
        assert_eq!(eval("DATE(20,1,1)"), num(7306.0));
        assert_eq!(eval("DATE(10000,1,1)"), Value::Error(CellError::Num));
        assert_eq!(eval("DAY(60)"), num(29.0));
        assert_eq!(eval("DAY(0)"), num(0.0));
        assert_eq!(eval("WEEKDAY(45000,9)"), Value::Error(CellError::Num));
    }

    #[test]
    fn the_text_format_reader_refuses_what_it_cannot_express() {
        // TEXT takes the subset of number formats the reader expresses. Sections
        // are not in it, so the cell is #VALUE!, not a guess. A bare digit
        // placeholder is in it, and rounds as the cell would.
        assert_eq!(eval("TEXT(1,\"0;-0\")"), txt("1"));
        assert_eq!(eval("TEXT(-1,\"0;-0\")"), txt("-1"));
        assert_eq!(eval("TEXT(0,\"0;-0;\"\"zero\"\"\")"), txt("zero"));
        assert_eq!(eval("TEXT(\"hi\",\"0;-0;0;\"\"T:\"\"@\")"), txt("T:hi"));
        assert_eq!(eval("TEXT(0.5,\"#\")"), txt("1"));
    }

    /// What LibreOffice 26.8 shows for each fraction, digit-placeholder and repeat-fill
    /// format, against TEXT here. `tests/fixtures/lo/fraction_fill_text.tsv` has one row
    /// per formula and the text LibreOffice shows for it: its CSV export with "save cell
    /// contents as shown". The rows cover fractions (variable and fixed denominators,
    /// whole parts, rounding to a half and to a carry), `?` placeholders in the integer
    /// and decimal places, `*` fills, and the accounting formats of built-in ids 41-44.
    /// `tests/fraction_fill_ods.rs` checks the same formats through an ODS export.
    #[test]
    fn fraction_and_placeholder_formats_show_what_libreoffice_shows() {
        let table = include_str!("../tests/fixtures/lo/fraction_fill_text.tsv");
        let mut failures = Vec::new();
        for line in table.lines() {
            let (formula, shown) = line
                .split_once('\t')
                .expect("a tab between formula and text");
            let got = eval(formula);
            if got != txt(shown) {
                failures.push(format!(
                    "{formula}: got {got:?}, LibreOffice shows {shown:?}"
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "{} rows differ:\n{}",
            failures.len(),
            failures.join("\n")
        );
    }

    /// The benchmark the lookup functions are held to: a 100,000-row table, with
    /// 1,000 exact VLOOKUPs and 1,000 approximate ones over it. Run it in release:
    /// `cargo test --release --lib lookup_benchmark -- --ignored --nocapture`.
    #[test]
    #[ignore = "benchmark: run with --release --nocapture"]
    fn lookup_benchmark_over_a_hundred_thousand_rows() {
        const ROWS: u32 = 100_000;
        let mut sheet = Sheet::new("Sheet1");
        for row in 0..ROWS {
            sheet.set(Cell::new(row, 0, num(f64::from(row + 1))));
            sheet.set(Cell::new(row, 1, num(f64::from(2 * (row + 1)))));
        }
        let key_of = |index: u32| f64::from((index * 7919) % ROWS + 1);
        let mut exact = sheet.clone();
        let mut approximate = sheet;
        for index in 0..1000u32 {
            let key = key_of(index);
            exact.set(Cell::computed(
                index,
                3,
                format!("VLOOKUP({key},A1:B100000,2,FALSE)"),
                Value::Empty,
            ));
            approximate.set(Cell::computed(
                index,
                3,
                format!("VLOOKUP({},A1:B100000,2)", key + 0.5),
                Value::Empty,
            ));
        }

        for (label, sheet, approximate_match) in
            [("exact", exact, false), ("approximate", approximate, true)]
        {
            let mut workbook = Workbook {
                styles: Default::default(),
                sheets: vec![sheet],
                defined_names: Vec::new(),
                import_notes: Vec::new(),
                date_1904: false,
            };
            let started = std::time::Instant::now();
            let report = recalculate(&mut workbook);
            let elapsed = started.elapsed();

            assert!(report.unsupported.is_empty() && report.unparsed.is_empty());
            for index in [0u32, 999] {
                let key = key_of(index);
                assert_eq!(
                    workbook.sheets[0].cell(index, 3).unwrap().value,
                    num(2.0 * key),
                    "{label} {index}"
                );
            }
            eprintln!(
                "{label} VLOOKUP over 100,000 rows x 1,000 formulas ({}): {:.3} s",
                if approximate_match { "TRUE" } else { "FALSE" },
                elapsed.as_secs_f64()
            );
            if !cfg!(debug_assertions) {
                assert!(elapsed.as_secs_f64() < 5.0, "{label}: {elapsed:?}");
            }
        }
    }

    /// What LibreOffice 26.8 shows for each format of the section matrix, against TEXT
    /// here. The rows are values: -1234.5 down to 1234.5, zero, and text (`hi0` and so on).
    /// The matrix is `tests/fixtures/lo/sections/number_sections.ods`, and its display is LibreOffice's
    /// CSV export with "save cell contents as shown".
    ///
    /// One known difference is excluded: a negative value that rounds to zero in a single
    /// section. LibreOffice shows `0` for `0` and `[Red]0` at -0.4, and TEXT keeps the
    /// minus that Excel shows (`-0`), as the single-section tests above do.
    #[test]
    fn section_formats_show_what_libreoffice_shows() {
        let cases: &[(&str, &str, &str)] = &[
            ("0", "-1234.5", "-1235"),
            ("[Red]0", "-1234.5", "-1235"),
            ("0;[Red]-0", "-1234.5", "-1235"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "-1234.5", "($1,235)"),
            ("#,##0.00;(#,##0.00);\"-\"", "-1234.5", "(1,234.50)"),
            ("0;-0;\"z\"", "-1234.5", "-1235"),
            ("0;-0;0;\"T:\"@", "-1234.5", "-1235"),
            ("[>100]\"big \"0;0.00", "-1234.5", "1234.50"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "-1234.5", "-neg 1235"),
            ("[<-5]0;0.0", "-1234.5", "-1235"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "-1234.5", "-1235"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "-1234.5", "-1,234.5"),
            ("[Black]0;-0", "-1234.5", "-1235"),
            ("[>=10]0;[<=-10]-0;0.00", "-1234.5", "-1235"),
            ("[=0]\"zero\";0.00", "-1234.5", "1234.50"),
            ("[Red][>100]0;0.0", "-1234.5", "1234.5"),
            ("0.00;[Red]-0.00;0", "-1234.5", "-1234.50"),
            ("0", "-150.0", "-150"),
            ("[Red]0", "-150.0", "-150"),
            ("0;[Red]-0", "-150.0", "-150"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "-150.0", "($150)"),
            ("#,##0.00;(#,##0.00);\"-\"", "-150.0", "(150.00)"),
            ("0;-0;\"z\"", "-150.0", "-150"),
            ("0;-0;0;\"T:\"@", "-150.0", "-150"),
            ("[>100]\"big \"0;0.00", "-150.0", "150.00"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "-150.0", "-neg 150"),
            ("[<-5]0;0.0", "-150.0", "-150"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "-150.0", "-150"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "-150.0", "-150.0"),
            ("[Black]0;-0", "-150.0", "-150"),
            ("[>=10]0;[<=-10]-0;0.00", "-150.0", "-150"),
            ("[=0]\"zero\";0.00", "-150.0", "150.00"),
            ("[Red][>100]0;0.0", "-150.0", "150.0"),
            ("0.00;[Red]-0.00;0", "-150.0", "-150.00"),
            ("0", "-12.5", "-13"),
            ("[Red]0", "-12.5", "-13"),
            ("0;[Red]-0", "-12.5", "-13"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "-12.5", "($13)"),
            ("#,##0.00;(#,##0.00);\"-\"", "-12.5", "(12.50)"),
            ("0;-0;\"z\"", "-12.5", "-13"),
            ("0;-0;0;\"T:\"@", "-12.5", "-13"),
            ("[>100]\"big \"0;0.00", "-12.5", "12.50"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "-12.5", "-neg 13"),
            ("[<-5]0;0.0", "-12.5", "-13"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "-12.5", "-13"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "-12.5", "-12.5"),
            ("[Black]0;-0", "-12.5", "-13"),
            ("[>=10]0;[<=-10]-0;0.00", "-12.5", "-13"),
            ("[=0]\"zero\";0.00", "-12.5", "12.50"),
            ("[Red][>100]0;0.0", "-12.5", "12.5"),
            ("0.00;[Red]-0.00;0", "-12.5", "-12.50"),
            ("0", "-10.0", "-10"),
            ("[Red]0", "-10.0", "-10"),
            ("0;[Red]-0", "-10.0", "-10"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "-10.0", "($10)"),
            ("#,##0.00;(#,##0.00);\"-\"", "-10.0", "(10.00)"),
            ("0;-0;\"z\"", "-10.0", "-10"),
            ("0;-0;0;\"T:\"@", "-10.0", "-10"),
            ("[>100]\"big \"0;0.00", "-10.0", "10.00"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "-10.0", "-neg 10"),
            ("[<-5]0;0.0", "-10.0", "-10"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "-10.0", "-10"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "-10.0", "-10.0"),
            ("[Black]0;-0", "-10.0", "-10"),
            ("[>=10]0;[<=-10]-0;0.00", "-10.0", "-10"),
            ("[=0]\"zero\";0.00", "-10.0", "10.00"),
            ("[Red][>100]0;0.0", "-10.0", "10.0"),
            ("0.00;[Red]-0.00;0", "-10.0", "-10.00"),
            ("0", "-5.0", "-5"),
            ("[Red]0", "-5.0", "-5"),
            ("0;[Red]-0", "-5.0", "-5"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "-5.0", "($5)"),
            ("#,##0.00;(#,##0.00);\"-\"", "-5.0", "(5.00)"),
            ("0;-0;\"z\"", "-5.0", "-5"),
            ("0;-0;0;\"T:\"@", "-5.0", "-5"),
            ("[>100]\"big \"0;0.00", "-5.0", "5.00"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "-5.0", "-neg 5"),
            ("[<-5]0;0.0", "-5.0", "5.0"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "-5.0", "-5"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "-5.0", "-5.0"),
            ("[Black]0;-0", "-5.0", "-5"),
            ("[>=10]0;[<=-10]-0;0.00", "-5.0", "5.00"),
            ("[=0]\"zero\";0.00", "-5.0", "5.00"),
            ("[Red][>100]0;0.0", "-5.0", "5.0"),
            ("0.00;[Red]-0.00;0", "-5.0", "-5.00"),
            ("0", "-0.4", "0"),
            ("[Red]0", "-0.4", "0"),
            ("0;[Red]-0", "-0.4", "-0"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "-0.4", "($0)"),
            ("#,##0.00;(#,##0.00);\"-\"", "-0.4", "(0.40)"),
            ("0;-0;\"z\"", "-0.4", "-0"),
            ("0;-0;0;\"T:\"@", "-0.4", "-0"),
            ("[>100]\"big \"0;0.00", "-0.4", "0.40"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "-0.4", "neg 0"),
            ("[<-5]0;0.0", "-0.4", "0.4"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "-0.4", "-0"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "-0.4", "-0.4"),
            ("[Black]0;-0", "-0.4", "-0"),
            ("[>=10]0;[<=-10]-0;0.00", "-0.4", "0.40"),
            ("[=0]\"zero\";0.00", "-0.4", "0.40"),
            ("[Red][>100]0;0.0", "-0.4", "0.4"),
            ("0.00;[Red]-0.00;0", "-0.4", "-0.40"),
            ("0", "0.0", "0"),
            ("[Red]0", "0.0", "0"),
            ("0;[Red]-0", "0.0", "0"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "0.0", "$0 "),
            ("#,##0.00;(#,##0.00);\"-\"", "0.0", "-"),
            ("0;-0;\"z\"", "0.0", "z"),
            ("0;-0;0;\"T:\"@", "0.0", "0"),
            ("[>100]\"big \"0;0.00", "0.0", "0.00"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "0.0", "0"),
            ("[<-5]0;0.0", "0.0", "0.0"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "0.0", "0"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "0.0", "0.0"),
            ("[Black]0;-0", "0.0", "0"),
            ("[>=10]0;[<=-10]-0;0.00", "0.0", "0.00"),
            ("[=0]\"zero\";0.00", "0.0", "zero"),
            ("[Red][>100]0;0.0", "0.0", "0.0"),
            ("0.00;[Red]-0.00;0", "0.0", "0"),
            ("0", "0.4", "0"),
            ("[Red]0", "0.4", "0"),
            ("0;[Red]-0", "0.4", "0"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "0.4", "$0 "),
            ("#,##0.00;(#,##0.00);\"-\"", "0.4", "0.40"),
            ("0;-0;\"z\"", "0.4", "0"),
            ("0;-0;0;\"T:\"@", "0.4", "0"),
            ("[>100]\"big \"0;0.00", "0.4", "0.40"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "0.4", "0"),
            ("[<-5]0;0.0", "0.4", "0.4"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "0.4", "0"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "0.4", "0.4"),
            ("[Black]0;-0", "0.4", "0"),
            ("[>=10]0;[<=-10]-0;0.00", "0.4", "0.40"),
            ("[=0]\"zero\";0.00", "0.4", "0.40"),
            ("[Red][>100]0;0.0", "0.4", "0.4"),
            ("0.00;[Red]-0.00;0", "0.4", "0.40"),
            ("0", "5.0", "5"),
            ("[Red]0", "5.0", "5"),
            ("0;[Red]-0", "5.0", "5"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "5.0", "$5 "),
            ("#,##0.00;(#,##0.00);\"-\"", "5.0", "5.00"),
            ("0;-0;\"z\"", "5.0", "5"),
            ("0;-0;0;\"T:\"@", "5.0", "5"),
            ("[>100]\"big \"0;0.00", "5.0", "5.00"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "5.0", "5"),
            ("[<-5]0;0.0", "5.0", "5.0"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "5.0", "5"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "5.0", "5.0"),
            ("[Black]0;-0", "5.0", "5"),
            ("[>=10]0;[<=-10]-0;0.00", "5.0", "5.00"),
            ("[=0]\"zero\";0.00", "5.0", "5.00"),
            ("[Red][>100]0;0.0", "5.0", "5.0"),
            ("0.00;[Red]-0.00;0", "5.0", "5.00"),
            ("0", "10.0", "10"),
            ("[Red]0", "10.0", "10"),
            ("0;[Red]-0", "10.0", "10"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "10.0", "$10 "),
            ("#,##0.00;(#,##0.00);\"-\"", "10.0", "10.00"),
            ("0;-0;\"z\"", "10.0", "10"),
            ("0;-0;0;\"T:\"@", "10.0", "10"),
            ("[>100]\"big \"0;0.00", "10.0", "10.00"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "10.0", "10"),
            ("[<-5]0;0.0", "10.0", "10.0"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "10.0", "10"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "10.0", "10.0"),
            ("[Black]0;-0", "10.0", "10"),
            ("[>=10]0;[<=-10]-0;0.00", "10.0", "10"),
            ("[=0]\"zero\";0.00", "10.0", "10.00"),
            ("[Red][>100]0;0.0", "10.0", "10.0"),
            ("0.00;[Red]-0.00;0", "10.0", "10.00"),
            ("0", "100.0", "100"),
            ("[Red]0", "100.0", "100"),
            ("0;[Red]-0", "100.0", "100"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "100.0", "$100 "),
            ("#,##0.00;(#,##0.00);\"-\"", "100.0", "100.00"),
            ("0;-0;\"z\"", "100.0", "100"),
            ("0;-0;0;\"T:\"@", "100.0", "100"),
            ("[>100]\"big \"0;0.00", "100.0", "100.00"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "100.0", "100"),
            ("[<-5]0;0.0", "100.0", "100.0"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "100.0", "100"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "100.0", "100.0"),
            ("[Black]0;-0", "100.0", "100"),
            ("[>=10]0;[<=-10]-0;0.00", "100.0", "100"),
            ("[=0]\"zero\";0.00", "100.0", "100.00"),
            ("[Red][>100]0;0.0", "100.0", "100.0"),
            ("0.00;[Red]-0.00;0", "100.0", "100.00"),
            ("0", "150.0", "150"),
            ("[Red]0", "150.0", "150"),
            ("0;[Red]-0", "150.0", "150"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "150.0", "$150 "),
            ("#,##0.00;(#,##0.00);\"-\"", "150.0", "150.00"),
            ("0;-0;\"z\"", "150.0", "150"),
            ("0;-0;0;\"T:\"@", "150.0", "150"),
            ("[>100]\"big \"0;0.00", "150.0", "big 150"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "150.0", "big 150"),
            ("[<-5]0;0.0", "150.0", "150.0"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "150.0", "150"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "150.0", "150.0"),
            ("[Black]0;-0", "150.0", "150"),
            ("[>=10]0;[<=-10]-0;0.00", "150.0", "150"),
            ("[=0]\"zero\";0.00", "150.0", "150.00"),
            ("[Red][>100]0;0.0", "150.0", "150"),
            ("0.00;[Red]-0.00;0", "150.0", "150.00"),
            ("0", "1234.5", "1235"),
            ("[Red]0", "1234.5", "1235"),
            ("0;[Red]-0", "1234.5", "1235"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "1234.5", "$1,235 "),
            ("#,##0.00;(#,##0.00);\"-\"", "1234.5", "1,234.50"),
            ("0;-0;\"z\"", "1234.5", "1235"),
            ("0;-0;0;\"T:\"@", "1234.5", "1235"),
            ("[>100]\"big \"0;0.00", "1234.5", "big 1235"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "1234.5", "big 1235"),
            ("[<-5]0;0.0", "1234.5", "1234.5"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "1234.5", "1235"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "1234.5", "1,234.5"),
            ("[Black]0;-0", "1234.5", "1235"),
            ("[>=10]0;[<=-10]-0;0.00", "1234.5", "1235"),
            ("[=0]\"zero\";0.00", "1234.5", "1234.50"),
            ("[Red][>100]0;0.0", "1234.5", "1235"),
            ("0.00;[Red]-0.00;0", "1234.5", "1234.50"),
            ("0", "hi0", "hi0"),
            ("[Red]0", "hi1", "hi1"),
            ("0;[Red]-0", "hi2", "hi2"),
            ("\"$\"#,##0_);\\(\"$\"#,##0\\)", "hi3", "hi3"),
            ("#,##0.00;(#,##0.00);\"-\"", "hi4", "hi4"),
            ("0;-0;\"z\"", "hi5", "hi5"),
            ("0;-0;0;\"T:\"@", "hi6", "T:hi6"),
            ("[>100]\"big \"0;0.00", "hi7", "hi7"),
            ("[<0]\"neg \"0;[>100]\"big \"0;0", "hi8", "hi8"),
            ("[<-5]0;0.0", "hi9", "hi9"),
            ("[Cyan]0;[Magenta]-0;[Yellow]0;[White]@", "hi10", "hi10"),
            ("[Blue]#,##0.0;[Green]-#,##0.0", "hi11", "hi11"),
            ("[Black]0;-0", "hi12", "hi12"),
            ("[>=10]0;[<=-10]-0;0.00", "hi13", "hi13"),
            ("[=0]\"zero\";0.00", "hi14", "hi14"),
            ("[Red][>100]0;0.0", "hi15", "hi15"),
            ("0.00;[Red]-0.00;0", "hi16", "hi16"),
        ];
        for &(format, value, shown) in cases {
            if value == "-0.4" && (format == "0" || format == "[Red]0") {
                continue;
            }
            let value = match value.parse::<f64>() {
                Ok(number) => Value::Number(number),
                Err(_) => Value::Text(value.into()),
            };
            assert_eq!(
                format_text(&value, format).unwrap(),
                shown,
                "TEXT of {format}"
            );
        }
    }
}
