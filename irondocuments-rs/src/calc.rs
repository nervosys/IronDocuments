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
use std::collections::HashMap;

use crate::formats::format_number;
use crate::sheet::{Cell, CellError, Sheet, Value, Workbook, parse_a1};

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
            args.push(self.expression(0)?);
            self.skip_space();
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

/// A computed value to write into a cell, by sheet index and address.
type Write = (usize, u32, u32, Value);

/// Recompute every formula, reporting what it found and returning the values
/// that a recalculation should write. [`check`] keeps only the report.
fn survey(workbook: &Workbook) -> (RecalcReport, Vec<Write>) {
    let mut engine = Engine::new(workbook);
    let mut report = RecalcReport::default();
    let mut writes = Vec::new();

    for (index, sheet) in workbook.sheets.iter().enumerate() {
        for cell in sheet.formulas() {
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

    (report, writes)
}

/// Recompute every formula and write the results into the workbook.
///
/// Cells in a cycle, formulas that will not parse, and cells that call an
/// unsupported function keep the value they had: there is no answer to write,
/// and a zero or an error would be an invention. The exception is an
/// unsupported cell with nothing stored, which takes `#NAME?`.
pub fn recalculate(workbook: &mut Workbook) -> RecalcReport {
    let (report, writes) = survey(workbook);
    let updates: HashMap<Address, Value> = writes
        .into_iter()
        .map(|(index, row, column, value)| ((index, row, column), value))
        .collect();

    for (index, sheet) in workbook.sheets.iter_mut().enumerate() {
        for cell in &mut sheet.cells {
            if cell.formula.is_none() {
                continue;
            }
            if let Some(value) = updates.get(&(index, cell.row, cell.column)) {
                cell.value = value.clone();
            }
        }
    }
    report
}

/// Whether a function is implemented. Every other name answers `#NAME?` and is
/// reported as unsupported when a formula calls it. `IF`, `IFERROR`, `IFNA`,
/// `CHOOSE`, the [`RANGE_FUNCTIONS`] and the [`LOOKUP_FUNCTIONS`] are evaluated
/// by [`Engine::call`]; the rest by [`apply`].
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
        _ => left == right,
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
        }
    }

    fn sheet(&self, index: usize) -> Option<&'a Sheet> {
        self.workbook.sheets.get(index)
    }

    fn cell(&self, address: Address) -> Option<&'a Cell> {
        self.sheet(address.0)?.cell(address.1, address.2)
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
    fn unsupported_call(&self, expr: &Expr, looked_up: &mut Vec<String>) -> Option<String> {
        match expr {
            Expr::Call { name, args } => {
                if !implements(name) {
                    return Some(name.clone());
                }
                args.iter()
                    .find_map(|arg| self.unsupported_call(arg, looked_up))
            }
            Expr::Name(name) => {
                let key = name.to_ascii_lowercase();
                if looked_up.contains(&key) {
                    return None;
                }
                let defined = self
                    .workbook
                    .defined_names
                    .iter()
                    .find(|defined| defined.name.eq_ignore_ascii_case(name))?;
                looked_up.push(key);
                let expr = parse(&defined.refers_to).ok()?;
                self.unsupported_call(&expr, looked_up)
            }
            Expr::Unary { operand, .. } => self.unsupported_call(operand, looked_up),
            Expr::Binary { left, right, .. } => self
                .unsupported_call(left, looked_up)
                .or_else(|| self.unsupported_call(right, looked_up)),
            Expr::Number(_)
            | Expr::Text(_)
            | Expr::Bool(_)
            | Expr::Error(_)
            | Expr::Ref { .. }
            | Expr::Range { .. } => None,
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
        let Some(formula) = cell.formula.clone() else {
            let value = cell.value.clone();
            self.state.insert(address, State::Done(value.clone()));
            return value;
        };

        self.state.insert(address, State::InProgress);
        let value = match parse(&formula) {
            Ok(expr) => match self.unsupported_call(&expr, &mut Vec::new()) {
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

            // A range in scalar position is not a value. Excel resolves it by
            // implicit intersection; refusing is the honest answer for a build
            // that does not implement that.
            Expr::Range { .. } => Value::Error(CellError::Value),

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
        }
    }

    /// A defined name expands to the formula it stands for.
    fn resolve_name(&mut self, name: &str, sheet: usize) -> Value {
        let target = self
            .workbook
            .defined_names
            .iter()
            .find(|defined| defined.name.eq_ignore_ascii_case(name));
        let Some(target) = target else {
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
                    Ok(true) => self.eval(&args[1], sheet),
                    Ok(false) => match args.get(2) {
                        Some(otherwise) => self.eval(otherwise, sheet),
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
                    Value::Error(_) => self.eval(&args[1], sheet),
                    other => other,
                };
            }
            "IFNA" => {
                if args.len() != 2 {
                    return Value::Error(CellError::Value);
                }
                let value = self.eval(&args[0], sheet);
                return match value {
                    Value::Error(CellError::NotAvailable) => self.eval(&args[1], sheet),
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
                return self.eval(&args[index as usize], sheet);
            }
            _ if RANGE_FUNCTIONS.contains(&name) => {
                return self.range_call(name, args, sheet);
            }
            _ if LOOKUP_FUNCTIONS.contains(&name) => {
                return self.lookup_call(name, args, sheet);
            }
            _ => {}
        }

        let mut values = Vec::new();
        for arg in args {
            values.extend(self.spread(arg, sheet));
        }
        apply(name, &values)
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
fn apply(name: &str, args: &[Value]) -> Value {
    /// Every argument as a number, propagating the first error.
    fn numbers(args: &[Value]) -> Result<Vec<f64>, CellError> {
        args.iter()
            .filter(|value| !value.is_empty())
            .map(to_number)
            .collect()
    }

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
            "ROUND" => {
                let values = numbers(args)?;
                let (number, digits) = (
                    *values.first().ok_or(CellError::Value)?,
                    values.get(1).copied().unwrap_or(0.0),
                );
                let scale = 10f64.powi(digits as i32);
                Value::Number((number * scale).round() / scale)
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
            "TRIM" => Value::Text(to_text(one(args)?).trim().to_string()),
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
    cells: &'a [Cell],
    at: usize,
    area: Area,
}

impl<'a> Stream<'a> {
    fn new(sheet: &'a Sheet, index: usize, area: Area) -> Stream<'a> {
        Stream {
            sheet: index,
            cells: &sheet.cells,
            // Cells are sorted by row, so the first candidate is found by bisection.
            at: sheet
                .cells
                .partition_point(|cell| cell.row < area.first_row),
            area,
        }
    }

    /// The next existing cell inside the area, without taking it.
    fn peek(&mut self) -> Option<&'a Cell> {
        let cells = self.cells;
        while let Some(cell) = cells.get(self.at) {
            if cell.row > self.area.last_row {
                self.at = cells.len();
                return None;
            }
            if (self.area.first_column..=self.area.last_column).contains(&cell.column) {
                return Some(cell);
            }
            self.at += 1;
        }
        None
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
                let defined = self
                    .workbook
                    .defined_names
                    .iter()
                    .find(|defined| defined.name.eq_ignore_ascii_case(name))
                    .ok_or(CellError::Name)?;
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
                        stream.at += 1;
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
            stream.at += 1;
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
        let low = sheet
            .cells
            .partition_point(|cell| cell.row < area.first_row);
        let high = sheet
            .cells
            .partition_point(|cell| cell.row <= area.last_row);
        let span = &sheet.cells[low..high];
        let inside =
            move |cell: &&Cell| (area.first_column..=area.last_column).contains(&cell.column);
        let indexed = move |cell: &'a Cell| (area.index_of(cell), cell);
        if reverse {
            Ok(Box::new(span.iter().rev().filter(inside).map(indexed)))
        } else {
            Ok(Box::new(span.iter().filter(inside).map(indexed)))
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
            None => match args.get(3) {
                Some(expr) => Ok(self.eval(expr, sheet)),
                None => Err(CellError::NotAvailable),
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
                        stream.at += 1;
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

    fn sheet_with(cells: &[(u32, u32, Value, Option<&str>)]) -> Workbook {
        let mut sheet = Sheet::new("Sheet1");
        for (row, column, value, formula) in cells {
            sheet.set(Cell {
                row: *row,
                column: *column,
                value: value.clone(),
                formula: formula.map(str::to_string),
                number_format: None,
                href: None,
            });
        }
        Workbook {
            sheets: vec![sheet],
            defined_names: Vec::new(),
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
    const UNIMPLEMENTED: [&str; 4] = ["SEARCH", "FIND", "OFFSET", "INDIRECT"];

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
            sheets: vec![sheet],
            defined_names: Vec::new(),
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
            sheets: vec![sheet],
            defined_names: vec![crate::sheet::DefinedName {
                name: "Lookup".into(),
                refers_to: "OFFSET(Sheet1!A1,1,0)".into(),
                sheet: None,
            }],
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
            sheets: vec![sheet],
            defined_names: Vec::new(),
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
        let unknown = ["FOO", "NOW", "TODAY", "RAND", "PMT", "ISNUMBER", "IFS"];
        for name in IMPLEMENTED
            .iter()
            .copied()
            .chain(UNIMPLEMENTED)
            .chain(unknown)
        {
            assert_eq!(
                implements(name),
                // IF, IFERROR, IFNA, CHOOSE and the range and lookup functions are
                // evaluated by `call`, not `apply`.
                matches!(name, "IF" | "IFERROR" | "IFNA" | "CHOOSE")
                    || RANGE_FUNCTIONS.contains(&name)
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
            row: 0,
            column: 0,
            value: Value::Empty,
            formula: Some("'My Rates'!A1*100".into()),
            number_format: None,
            href: None,
        });
        main.set(Cell {
            row: 1,
            column: 0,
            value: Value::Empty,
            formula: Some("Nowhere!A1".into()),
            number_format: None,
            href: None,
        });

        let mut workbook = Workbook {
            sheets: vec![main, rates],
            defined_names: Vec::new(),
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
            row: 1,
            column: 0,
            value: Value::Empty,
            formula: Some("Tax_Rate*4".into()),
            number_format: None,
            href: None,
        });
        let mut workbook = Workbook {
            sheets: vec![sheet],
            defined_names: vec![crate::sheet::DefinedName {
                name: "Tax_Rate".into(),
                refers_to: "Sheet1!$A$1".into(),
                sheet: None,
            }],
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
            sheets: vec![sheet],
            defined_names: Vec::new(),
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
            sheet.set(Cell::computed(index as u32, 4, *formula, Value::Empty));
        }

        let mut workbook = Workbook {
            sheets: vec![sheet],
            defined_names: Vec::new(),
        };
        let report = recalculate(&mut workbook);
        assert!(report.unsupported.is_empty() && report.unparsed.is_empty());

        // n = number, t = text, b = boolean, e = error, - = empty.
        let mut out = String::new();
        for index in 0..formulas.len() {
            let line = match &workbook.sheets[0].cell(index as u32, 4).unwrap().value {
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
            sheets: vec![sheet],
            defined_names: Vec::new(),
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
                sheets: vec![sheet],
                defined_names: Vec::new(),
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
}
