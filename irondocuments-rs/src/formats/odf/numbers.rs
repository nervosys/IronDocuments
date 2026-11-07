// SPDX-License-Identifier: AGPL-3.0-or-later
//! Number formats for OpenDocument data styles, and the format codes the model keeps.
//!
//! A cell's format is one Excel-style code (`Cell::number_format`), the same string
//! xlsx stores. This module is the one place that says which codes are expressible
//! and how each maps to an ODS data style, in both directions:
//!
//! - [`parse_code`] reads a code into [`Piece`]s and refuses anything it cannot
//!   express exactly: conditions, colours, fractions, scientific notation, elapsed
//!   time, text formats and the rest.
//! - [`render_code`] writes pieces back as the canonical code. Reading an ODS data
//!   style produces pieces and renders them, so an imported format is always
//!   canonical and writes back to the same data style.
//! - [`ods_style_xml`] writes pieces as the matching OpenDocument data style.
//!
//! A data style that cannot be expressed is recorded with its reason and refused
//! where a cell uses it. Nothing is dropped quietly.
use crate::xml::{Element, Event, Reader, ns};
use std::collections::{HashMap, HashSet};

const NUMBER: &str = "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0";

/// Most integer digits a format may demand.
const MAX_INTEGER_DIGITS: u32 = 16;
/// Most decimal places a format may show.
const MAX_DECIMALS: u32 = 6;
/// Most exponent digits a scientific format may demand.
const MAX_EXPONENT_DIGITS: u32 = 3;

/// One part of a format, in display order.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Text shown as written.
    Literal(String),
    /// The numeric body: at least `min_int` integer digits (grouped as `#,##0` when
    /// `grouping`), then exactly `decimals` places.
    Number {
        min_int: u32,
        grouping: bool,
        decimals: u32,
    },
    /// A percent sign, which also multiplies the stored value by 100.
    Percent,
    /// A date or time field.
    Field(Field),
    /// The `@` placeholder of a text format: the text the cell holds, as written.
    Text,
    /// A space as wide as the character `c`, written `_c` in a code. Excel pads with
    /// that character's width. OpenDocument has no width here, so the space is written
    /// as LibreOffice writes it: a space marked with `loext:blank-width-char`.
    Blank(char),
    /// Scientific notation: a mantissa with `decimals` places, and an exponent of
    /// `exponent_digits` digits or more. Without `engineering` the mantissa is one
    /// digit before the point (`0.00E+00`); with it the exponent is a multiple of
    /// three and the mantissa has one to three digits (`##0.0E+0`). `forced_sign`
    /// writes a plus sign on a positive exponent.
    Scientific {
        decimals: u32,
        exponent_digits: u32,
        forced_sign: bool,
        engineering: bool,
    },
}

/// A date or time field. `long` is the two-digit or full-name form.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Field {
    Day { long: bool },
    Weekday { long: bool },
    Month { long: bool, textual: bool },
    Year { long: bool },
    Hours { long: bool },
    Minutes { long: bool },
    Seconds { long: bool },
    AmPm,
}

/// What a format displays, which decides how a stored number reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Number,
    Percent,
    Date,
    Time,
    /// A text placeholder, which shows the cell's text as written.
    Text,
}

/// Characters that may stand unquoted in a canonical code. Digits, letters, `.`,
/// `,`, `"`, `\`, `%` and `[` never do: they belong to the grammar.
fn bare(c: char) -> bool {
    matches!(c, ' ' | '-' | '+' | '$' | '(' | ')' | ':' | '/')
}

/// Refuses text that the grammar cannot carry: quotes, backslashes, control characters.
fn check_text(text: &str) -> Result<(), String> {
    if text.chars().any(|c| c == '"' || c == '\\') {
        Err("quotes and backslashes in format text are not implemented".into())
    } else if text.chars().any(char::is_control) {
        Err("control characters in format text are not implemented".into())
    } else {
        Ok(())
    }
}

/// Joins neighbouring literal pieces and drops empty ones.
fn merge(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match piece {
            Piece::Literal(text) => {
                if text.is_empty() {
                    continue;
                }
                if let Some(Piece::Literal(last)) = out.last_mut() {
                    last.push_str(&text);
                } else {
                    out.push(Piece::Literal(text));
                }
            }
            other => out.push(other),
        }
    }
    out
}

/// Whether the month or minute field at `at` sits beside an hour or a second. Excel
/// reads an `m` there as minutes, and so does this module.
fn minute_position(pieces: &[Piece], at: usize) -> bool {
    let before = pieces[..at]
        .iter()
        .rev()
        .find(|piece| !matches!(piece, Piece::Literal(_) | Piece::Blank(_)));
    let after = pieces[at + 1..]
        .iter()
        .find(|piece| !matches!(piece, Piece::Literal(_) | Piece::Blank(_)));
    matches!(before, Some(Piece::Field(Field::Hours { .. })))
        || matches!(after, Some(Piece::Field(Field::Seconds { .. })))
}

/// Turns month fields that stand beside an hour or second into minutes, as Excel does.
fn read_minutes(pieces: &mut [Piece]) {
    for at in 0..pieces.len() {
        if let Piece::Field(Field::Month {
            long,
            textual: false,
        }) = pieces[at]
            && minute_position(pieces, at)
        {
            pieces[at] = Piece::Field(Field::Minutes { long });
        }
    }
}

/// Refuses a minute field with no hour or second beside it, and a month that would
/// read as minutes. Either would show something other than what the author wrote.
fn check_fields(pieces: &[Piece]) -> Result<(), String> {
    for (at, piece) in pieces.iter().enumerate() {
        match piece {
            Piece::Field(Field::Minutes { .. }) if !minute_position(pieces, at) => {
                return Err("minutes need an hour or a second beside them".into());
            }
            Piece::Field(Field::Month { .. }) if minute_position(pieces, at) => {
                return Err("a month beside an hour or a second is ambiguous".into());
            }
            _ => {}
        }
    }
    Ok(())
}

/// Checks that pieces describe one display, and says which family it is.
fn validate(pieces: &[Piece]) -> Result<Family, String> {
    let mut numbers = 0;
    let mut percents = 0;
    let mut scientific = false;
    let mut date = false;
    let mut time = false;
    let mut placeholder = false;
    for piece in pieces {
        match piece {
            Piece::Literal(text) => check_text(text)?,
            Piece::Number {
                min_int,
                grouping,
                decimals,
            } => {
                numbers += 1;
                if *min_int > MAX_INTEGER_DIGITS {
                    return Err("more than 16 integer digits are not implemented".into());
                }
                if *grouping && *min_int != 1 {
                    return Err(
                        "grouping with more than one integer digit is not implemented".into(),
                    );
                }
                if *decimals > MAX_DECIMALS {
                    return Err("more than 6 decimal places are not implemented".into());
                }
            }
            Piece::Scientific {
                decimals,
                exponent_digits,
                ..
            } => {
                numbers += 1;
                scientific = true;
                if *decimals > MAX_DECIMALS {
                    return Err("more than 6 decimal places are not implemented".into());
                }
                if *exponent_digits == 0 || *exponent_digits > MAX_EXPONENT_DIGITS {
                    return Err("scientific notation needs 1 to 3 exponent digits".into());
                }
            }
            Piece::Percent => percents += 1,
            Piece::Text => placeholder = true,
            Piece::Blank(_) => {}
            Piece::Field(
                Field::Day { .. }
                | Field::Weekday { .. }
                | Field::Month { .. }
                | Field::Year { .. },
            ) => date = true,
            Piece::Field(_) => time = true,
        }
    }
    check_fields(pieces)?;
    if numbers > 1 {
        return Err("more than one number element is not implemented".into());
    }
    if percents > 1 {
        return Err("more than one percent sign is not implemented".into());
    }
    if placeholder {
        if numbers + percents > 0 || date || time {
            return Err("a text placeholder cannot also show a number or a date".into());
        }
        return Ok(Family::Text);
    }
    if date || time {
        if numbers + percents > 0 {
            return Err("a date or time cannot also show a number".into());
        }
        return Ok(if date { Family::Date } else { Family::Time });
    }
    match (numbers, percents) {
        (1, 1) if scientific => {
            Err("a percent sign with scientific notation is not implemented".into())
        }
        (1, 1) => Ok(Family::Percent),
        (1, 0) => Ok(Family::Number),
        (0, 1) => Err("a percent sign needs a number to show".into()),
        _ => Err("the format has no number, percent or date part".into()),
    }
}

fn letter_field(letter: char, run: usize) -> Result<Field, String> {
    Ok(match (letter, run) {
        ('y', 2) => Field::Year { long: false },
        ('y', 4) => Field::Year { long: true },
        ('d', 1) => Field::Day { long: false },
        ('d', 2) => Field::Day { long: true },
        ('d', 3) => Field::Weekday { long: false },
        ('d', 4) => Field::Weekday { long: true },
        ('m', 1) => Field::Month {
            long: false,
            textual: false,
        },
        ('m', 2) => Field::Month {
            long: true,
            textual: false,
        },
        ('m', 3) => Field::Month {
            long: false,
            textual: true,
        },
        ('m', 4) => Field::Month {
            long: true,
            textual: true,
        },
        ('h', 1) => Field::Hours { long: false },
        ('h', 2) => Field::Hours { long: true },
        ('s', 1) => Field::Seconds { long: false },
        ('s', 2) => Field::Seconds { long: true },
        _ => {
            return Err(format!(
                "the format field '{}' is not implemented",
                letter.to_string().repeat(run)
            ));
        }
    })
}

/// The digit placeholder run `#,##0.00`-style, starting at a `#` or `0`.
fn parse_number(token: &str) -> Result<Piece, String> {
    let (int, frac) = match token.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (token, None),
    };
    let decimals = match frac {
        None => 0,
        Some("") => return Err("a decimal point needs digits after it".into()),
        Some(frac) if frac.contains('.') => {
            return Err("more than one decimal point is not implemented".into());
        }
        Some(frac) if frac.bytes().all(|b| b == b'0') => frac.len() as u32,
        Some(_) => return Err("optional decimal places (#) are not implemented".into()),
    };
    let (min_int, grouping) = if int == "#,##0" {
        (1, true)
    } else if !int.is_empty() && int.bytes().all(|b| b == b'0') {
        (int.len() as u32, false)
    } else if !int.is_empty() && int.bytes().all(|b| b == b'#') {
        // An optional digit: `#` shows nothing for zero, and `#.00` shows `.50` for a half.
        (0, false)
    } else {
        return Err(format!("the digit pattern '{token}' is not implemented"));
    };
    Ok(Piece::Number {
        min_int,
        grouping,
        decimals,
    })
}

/// Parses the digits and exponent of a scientific format, from the digit token
/// before `E+` or `E-` and the number of zeros after the sign.
fn scientific_piece(token: &str, exponent_digits: u32, forced_sign: bool) -> Result<Piece, String> {
    let (int, frac) = match token.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (token, None),
    };
    let engineering = match int {
        "0" => false,
        "##0" => true,
        _ => {
            return Err(format!(
                "the digit pattern '{token}' with scientific notation is not implemented"
            ));
        }
    };
    let decimals = match frac {
        None => 0,
        Some("") => return Err("a decimal point needs digits after it".into()),
        Some(frac) if frac.bytes().all(|b| b == b'0') => frac.len() as u32,
        Some(_) => return Err("optional decimal places (#) are not implemented".into()),
    };
    if exponent_digits == 0 {
        return Err("scientific notation needs exponent digits after the sign".into());
    }
    if exponent_digits > MAX_EXPONENT_DIGITS {
        return Err("more than 3 exponent digits are not implemented".into());
    }
    Ok(Piece::Scientific {
        decimals,
        exponent_digits,
        forced_sign,
        engineering,
    })
}

/// Parses an Excel-style format code into pieces, refusing what it cannot express.
pub fn parse_code(code: &str) -> Result<Vec<Piece>, String> {
    let chars: Vec<char> = code.chars().collect();
    let mut pieces: Vec<Piece> = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if c == '"' {
            let close = chars[at + 1..]
                .iter()
                .position(|&x| x == '"')
                .ok_or("a quoted text is not closed")?;
            let text: String = chars[at + 1..at + 1 + close].iter().collect();
            check_text(&text)?;
            pieces.push(Piece::Literal(text));
            at += close + 2;
        } else if c == '\\' {
            let next = *chars.get(at + 1).ok_or("a backslash ends the format")?;
            check_text(&next.to_string())?;
            pieces.push(Piece::Literal(next.to_string()));
            at += 2;
        } else if c == '[' {
            if chars.get(at + 1) != Some(&'$') {
                return Err("bracketed format codes are not implemented".into());
            }
            let close = chars[at..]
                .iter()
                .position(|&x| x == ']')
                .ok_or("a bracketed currency symbol is not closed")?;
            let inner: String = chars[at + 2..at + close].iter().collect();
            // `[$€-407]`: the symbol, then an optional locale id after the last dash.
            let symbol = match inner.rsplit_once('-') {
                Some((symbol, id))
                    if !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit()) =>
                {
                    symbol.to_string()
                }
                _ => inner,
            };
            check_text(&symbol)?;
            pieces.push(Piece::Literal(symbol));
            at += close + 1;
        } else if c == '#' || c == '0' {
            let end = chars[at..]
                .iter()
                .position(|x| !matches!(x, '#' | '0' | ',' | '.'))
                .map_or(chars.len(), |p| at + p);
            let token: String = chars[at..end].iter().collect();
            if matches!(chars.get(end), Some('E' | 'e'))
                && matches!(chars.get(end + 1), Some('+' | '-'))
            {
                let exponent_end = chars[end + 2..]
                    .iter()
                    .position(|&x| x != '0')
                    .map_or(chars.len(), |p| end + 2 + p);
                pieces.push(scientific_piece(
                    &token,
                    (exponent_end - end - 2) as u32,
                    chars[end + 1] == '+',
                )?);
                at = exponent_end;
            } else {
                pieces.push(parse_number(&token)?);
                at = end;
            }
        } else if c == '@' {
            pieces.push(Piece::Text);
            at += 1;
        } else if c == '%' {
            pieces.push(Piece::Percent);
            at += 1;
        } else if c.is_ascii_alphabetic() {
            let lower = c.to_ascii_lowercase();
            if lower == 'a' {
                let word: String = chars[at..chars.len().min(at + 5)]
                    .iter()
                    .collect::<String>()
                    .to_ascii_lowercase();
                if word != "am/pm" {
                    return Err("the format letter 'a' is only supported as AM/PM".into());
                }
                pieces.push(Piece::Field(Field::AmPm));
                at += 5;
                continue;
            }
            let end = chars[at..]
                .iter()
                .position(|x| x.to_ascii_lowercase() != lower)
                .map_or(chars.len(), |p| at + p);
            pieces.push(Piece::Field(letter_field(lower, end - at)?));
            at = end;
        } else if c == '_' {
            let width = *chars
                .get(at + 1)
                .ok_or("an underscore needs a character after it")?;
            check_text(&width.to_string())?;
            pieces.push(Piece::Blank(width));
            at += 2;
        } else if c == '.' || c == ',' || bare(c) {
            // Outside a digit run, a dot or comma is ordinary text.
            pieces.push(Piece::Literal(c.to_string()));
            at += 1;
        } else if c == '*' {
            return Err("repeat-fill with '*' is not implemented".into());
        } else if c == '?' {
            return Err("digit placeholders '?' are not implemented".into());
        } else if c == ';' {
            return Err("format sections separated by ';' are not implemented".into());
        } else {
            return Err(format!("the format character '{c}' is not implemented"));
        }
    }
    let mut pieces = merge(pieces);
    read_minutes(&mut pieces);
    validate(&pieces)?;
    Ok(pieces)
}

fn field_code(field: Field) -> &'static str {
    match field {
        Field::Day { long: false } => "d",
        Field::Day { long: true } => "dd",
        Field::Weekday { long: false } => "ddd",
        Field::Weekday { long: true } => "dddd",
        Field::Month {
            long: false,
            textual: false,
        } => "m",
        Field::Month {
            long: true,
            textual: false,
        } => "mm",
        Field::Month {
            long: false,
            textual: true,
        } => "mmm",
        Field::Month {
            long: true,
            textual: true,
        } => "mmmm",
        Field::Year { long: false } => "yy",
        Field::Year { long: true } => "yyyy",
        Field::Hours { long: false } => "h",
        Field::Hours { long: true } => "hh",
        Field::Minutes { long: false } => "m",
        Field::Minutes { long: true } => "mm",
        Field::Seconds { long: false } => "s",
        Field::Seconds { long: true } => "ss",
        Field::AmPm => "AM/PM",
    }
}

/// The canonical Excel-style code for pieces. Parsing it again gives the same pieces.
pub fn render_code(pieces: &[Piece]) -> String {
    let mut out = String::new();
    for piece in pieces {
        match piece {
            Piece::Literal(text) => {
                if text.chars().all(bare) {
                    out.push_str(text);
                } else {
                    out.push('"');
                    out.push_str(text);
                    out.push('"');
                }
            }
            Piece::Number {
                min_int,
                grouping,
                decimals,
            } => {
                if *grouping {
                    out.push_str("#,##0");
                } else if *min_int == 0 {
                    out.push('#');
                } else {
                    out.extend(std::iter::repeat_n('0', *min_int as usize));
                }
                if *decimals > 0 {
                    out.push('.');
                    out.extend(std::iter::repeat_n('0', *decimals as usize));
                }
            }
            Piece::Percent => out.push('%'),
            Piece::Field(field) => out.push_str(field_code(*field)),
            Piece::Text => out.push('@'),
            Piece::Blank(width) => {
                out.push('_');
                out.push(*width);
            }
            Piece::Scientific {
                decimals,
                exponent_digits,
                forced_sign,
                engineering,
            } => {
                out.push_str(if *engineering { "##0" } else { "0" });
                if *decimals > 0 {
                    out.push('.');
                    out.extend(std::iter::repeat_n('0', *decimals as usize));
                }
                out.push('E');
                out.push(if *forced_sign { '+' } else { '-' });
                out.extend(std::iter::repeat_n('0', *exponent_digits as usize));
            }
        }
    }
    out
}

/// The OpenDocument data style for pieces, named `name`. Pieces that do not form one
/// display are refused with the reason.
pub fn ods_style_xml(name: &str, pieces: &[Piece]) -> Result<String, String> {
    let element = match validate(pieces)? {
        Family::Number => "number:number-style",
        Family::Percent => "number:percentage-style",
        Family::Date => "number:date-style",
        Family::Time => "number:time-style",
        Family::Text => "number:text-style",
    };
    let mut xml = format!("<{element} style:name=\"{name}\">");
    for piece in pieces {
        match piece {
            Piece::Literal(text) => {
                xml.push_str(&format!(
                    "<number:text>{}</number:text>",
                    crate::xml::escape(text)
                ));
            }
            Piece::Number {
                min_int,
                grouping,
                decimals,
            } => xml.push_str(&format!(
                "<number:number number:decimal-places=\"{decimals}\" number:min-decimal-places=\"{decimals}\" number:min-integer-digits=\"{min_int}\" number:grouping=\"{grouping}\"/>"
            )),
            Piece::Percent => xml.push_str("<number:text>%</number:text>"),
            Piece::Field(field) => xml.push_str(&field_xml(*field)),
            Piece::Text => xml.push_str("<number:text-content/>"),
            Piece::Blank(width) => xml.push_str(&format!(
                "<number:text loext:blank-width-char=\"{}\"> </number:text>",
                crate::xml::escape(&width.to_string())
            )),
            Piece::Scientific {
                decimals,
                exponent_digits,
                forced_sign,
                engineering,
            } => xml.push_str(&format!(
                "<number:scientific-number number:decimal-places=\"{decimals}\" loext:min-decimal-places=\"{decimals}\" number:min-integer-digits=\"1\" number:min-exponent-digits=\"{exponent_digits}\" loext:exponent-interval=\"{}\" loext:forced-exponent-sign=\"{forced_sign}\"/>",
                if *engineering { 3 } else { 1 }
            )),
        }
    }
    xml.push_str(&format!("</{element}>"));
    Ok(xml)
}

fn field_xml(field: Field) -> String {
    let style = |long: bool| if long { " number:style=\"long\"" } else { "" };
    match field {
        Field::Day { long } => format!("<number:day{}/>", style(long)),
        Field::Weekday { long } => format!("<number:day-of-week{}/>", style(long)),
        Field::Month { long, textual } => format!(
            "<number:month{}{}/>",
            style(long),
            if textual {
                " number:textual=\"true\""
            } else {
                ""
            }
        ),
        Field::Year { long } => format!("<number:year{}/>", style(long)),
        Field::Hours { long } => format!("<number:hours{}/>", style(long)),
        Field::Minutes { long } => format!("<number:minutes{}/>", style(long)),
        Field::Seconds { long } => format!("<number:seconds{}/>", style(long)),
        Field::AmPm => "<number:am-pm/>".into(),
    }
}

/// How a data style of one kind may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Number,
    Percent,
    Currency,
    Date,
    Time,
    Boolean,
    Text,
}

impl Kind {
    fn of(e: &Element) -> Option<Kind> {
        [
            ("number-style", Kind::Number),
            ("percentage-style", Kind::Percent),
            ("currency-style", Kind::Currency),
            ("date-style", Kind::Date),
            ("time-style", Kind::Time),
            ("boolean-style", Kind::Boolean),
            ("text-style", Kind::Text),
        ]
        .into_iter()
        .find(|(name, _)| e.is(NUMBER, name))
        .map(|(_, kind)| kind)
    }
}

/// A data style being read, up to its closing tag.
struct Open {
    name: String,
    local: String,
    kind: Kind,
    pieces: Vec<Piece>,
    /// The first reason this style cannot be expressed.
    reason: Option<String>,
    /// The text of the `number:text` or `number:currency-symbol` being read.
    text: Option<String>,
    /// The width character of the `number:text` being read, when it carries
    /// `loext:blank-width-char`.
    blank: Option<char>,
    /// Whether a `number:boolean` child was seen.
    boolean: bool,
}

/// A data-style attribute this reader expresses, or the reason it does not.
fn style_attribute(key: &str, value: &str) -> Result<(), String> {
    match key.rsplit(':').next().unwrap_or(key) {
        "name"
        | "volatile"
        | "display-name"
        | "language"
        | "country"
        | "rfc-language-tag"
        | "automatic-order"
        | "format-source"
        | "title"
        | "truncate-on-overflow" => Ok(()),
        "calendar" if value == "gregorian" => Ok(()),
        "calendar" => Err("locale-specific calendars are not implemented".into()),
        _ => Err(format!(
            "number format attribute '{key}' is not implemented"
        )),
    }
}

impl Open {
    fn start(e: &Element, kind: Kind) -> Open {
        let mut reason = None;
        for (key, value) in &e.attrs {
            if key.starts_with("xmlns") {
                continue;
            }
            if let Err(why) = style_attribute(key, value) {
                reason.get_or_insert(why);
            }
        }
        Open {
            name: e.attr_local("name").unwrap_or_default().to_string(),
            local: e.local.clone(),
            kind,
            pieces: Vec::new(),
            reason,
            text: None,
            blank: None,
            boolean: false,
        }
    }

    fn child(&mut self, e: &Element) -> Result<(), String> {
        const FIELD_ELEMENTS: [&str; 8] = [
            "day",
            "day-of-week",
            "month",
            "year",
            "hours",
            "minutes",
            "seconds",
            "am-pm",
        ];
        if e.is(NUMBER, "number") {
            if !matches!(self.kind, Kind::Number | Kind::Percent | Kind::Currency) {
                return Err(format!(
                    "a number element in a {} is not implemented",
                    self.local
                ));
            }
            self.pieces.push(number_element(e)?);
        } else if e.is(NUMBER, "scientific-number") {
            if self.kind != Kind::Number {
                return Err(format!(
                    "scientific notation in a {} is not implemented",
                    self.local
                ));
            }
            self.pieces.push(scientific_element(e)?);
        } else if e.is(NUMBER, "text-content") {
            if self.kind != Kind::Text {
                return Err(format!(
                    "a text placeholder in a {} is not implemented",
                    self.local
                ));
            }
            reject_attributes(e, "text-content")?;
            self.pieces.push(Piece::Text);
        } else if e.is(NUMBER, "text") {
            if self.kind == Kind::Boolean {
                return Err("boolean formats with text are not implemented".into());
            }
            // LibreOffice writes Excel's `_c` padding as a space that names its
            // width character. Any other attribute is refused.
            let mut width = None;
            for (key, value) in &e.attrs {
                if key.starts_with("xmlns") {
                    continue;
                }
                match key.rsplit(':').next() {
                    Some("blank-width-char") => {
                        let mut chars = value.chars();
                        match (chars.next(), chars.next()) {
                            (Some(c), None) => width = Some(c),
                            _ => return Err("a blank width must name one character".into()),
                        }
                    }
                    _ => return Err(format!("text attribute '{key}' is not implemented")),
                }
            }
            self.blank = width;
            self.text = Some(String::new());
        } else if e.is(NUMBER, "currency-symbol") {
            if self.kind != Kind::Currency {
                return Err(
                    "a currency symbol outside a currency format is not implemented".into(),
                );
            }
            for (key, _) in &e.attrs {
                if !key.starts_with("xmlns")
                    && !matches!(key.rsplit(':').next(), Some("language" | "country"))
                {
                    return Err(format!(
                        "currency symbol attribute '{key}' is not implemented"
                    ));
                }
            }
            self.text = Some(String::new());
        } else if let Some(name) = FIELD_ELEMENTS.into_iter().find(|name| e.is(NUMBER, name)) {
            if !matches!(self.kind, Kind::Date | Kind::Time) {
                return Err(format!(
                    "a date or time field in a {} is not implemented",
                    self.local
                ));
            }
            self.pieces.push(Piece::Field(field_element(e, name)?));
        } else if e.is(NUMBER, "boolean") {
            if self.kind != Kind::Boolean || self.boolean || !self.pieces.is_empty() {
                return Err("boolean formats with text are not implemented".into());
            }
            reject_attributes(e, "boolean")?;
            self.boolean = true;
        } else if e.is(ns::ODF_STYLE, "text-properties") {
            if e.attrs.iter().any(|(key, _)| !key.starts_with("xmlns")) {
                return Err(
                    "number format colour, font or other text formatting is not implemented".into(),
                );
            }
        } else if e.is(ns::ODF_STYLE, "map") {
            return Err("conditional number formats are not implemented".into());
        } else {
            return Err(format!(
                "number format element '{}' is not implemented",
                e.local
            ));
        }
        Ok(())
    }

    /// LibreOffice writes a blank that sits beside literal text as one `number:text`
    /// whose first character is the blank. Only that shape, a single width character
    /// with one leading space, is read; any other marked text is refused.
    fn finish_text(&mut self) {
        if let Some(text) = self.text.take() {
            match self.blank.take() {
                None => self.pieces.push(Piece::Literal(text)),
                Some(width) => match text.strip_prefix(' ') {
                    Some(rest) if !rest.starts_with(' ') => {
                        self.pieces.push(Piece::Blank(width));
                        if !rest.is_empty() {
                            self.pieces.push(Piece::Literal(rest.to_string()));
                        }
                    }
                    _ => {
                        self.reason.get_or_insert_with(|| {
                            "a blank width must mark a leading space".into()
                        });
                    }
                },
            }
        }
    }

    /// The canonical code and family of this style, or `None` for a boolean style,
    /// which changes nothing about the stored value.
    fn finish(mut self) -> Result<Option<(String, Family)>, String> {
        if let Some(reason) = self.reason.take() {
            return Err(reason);
        }
        self.finish_text();
        if let Some(reason) = self.reason.take() {
            return Err(reason);
        }
        if self.kind == Kind::Boolean {
            return match self.boolean && self.pieces.is_empty() {
                true => Ok(None),
                false => Err("boolean formats with text are not implemented".into()),
            };
        }
        // In a percentage style the sign is the one text that multiplies by 100.
        if self.kind == Kind::Percent {
            for piece in &mut self.pieces {
                if matches!(piece, Piece::Literal(text) if text.as_str() == "%") {
                    *piece = Piece::Percent;
                }
            }
        }
        let pieces = merge(self.pieces);
        let family = validate(&pieces)?;
        let fits = match self.kind {
            Kind::Number | Kind::Currency => family == Family::Number,
            Kind::Percent => family == Family::Percent,
            Kind::Date | Kind::Time => matches!(family, Family::Date | Family::Time),
            Kind::Text => family == Family::Text,
            Kind::Boolean => false,
        };
        if !fits {
            return Err(match self.kind {
                Kind::Percent => "a percentage style needs exactly one percent sign".into(),
                _ => format!("the {} does not describe its display", self.local),
            });
        }
        Ok(Some((render_code(&pieces), family)))
    }
}

fn reject_attributes(e: &Element, name: &str) -> Result<(), String> {
    match e.attrs.iter().find(|(key, _)| !key.starts_with("xmlns")) {
        Some((key, _)) => Err(format!("{name} attribute '{key}' is not implemented")),
        None => Ok(()),
    }
}

/// A `number:number` element: the digits of a format.
fn number_element(e: &Element) -> Result<Piece, String> {
    for (key, _) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        if !matches!(
            key.rsplit(':').next(),
            Some("decimal-places" | "min-decimal-places" | "min-integer-digits" | "grouping")
        ) {
            return Err(format!("number attribute '{key}' is not implemented"));
        }
    }
    let decimals = match e.attr_local("decimal-places") {
        Some(value) => value
            .parse::<u32>()
            .map_err(|_| "invalid decimal places".to_string())?,
        None => 0,
    };
    if let Some(value) = e.attr_local("min-decimal-places")
        && value.parse::<u32>().ok() != Some(decimals)
    {
        return Err(
            "a minimum decimal count other than the decimal places is not implemented".into(),
        );
    }
    let min_int = match e.attr_local("min-integer-digits") {
        Some(value) => value
            .parse::<u32>()
            .map_err(|_| "invalid integer digits".to_string())?,
        None => 1,
    };
    let grouping = match e.attr_local("grouping") {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err("invalid grouping".into()),
    };
    Ok(Piece::Number {
        min_int,
        grouping,
        decimals,
    })
}

/// A `number:scientific-number` element. LibreOffice writes the sign and the
/// engineering interval as its own attributes, in `loext`; the standard attributes
/// give the decimal places and the exponent digits. Any other attribute, and an
/// integer digit count other than one, is refused.
fn scientific_element(e: &Element) -> Result<Piece, String> {
    for (key, _) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        if !matches!(
            key.rsplit(':').next(),
            Some(
                "decimal-places"
                    | "min-decimal-places"
                    | "min-integer-digits"
                    | "min-exponent-digits"
                    | "exponent-interval"
                    | "forced-exponent-sign"
            )
        ) {
            return Err(format!("scientific attribute '{key}' is not implemented"));
        }
    }
    let number = |name: &str, default: u32| -> Result<u32, String> {
        match e.attr_local(name) {
            Some(value) => value
                .parse::<u32>()
                .map_err(|_| format!("invalid scientific {name}")),
            None => Ok(default),
        }
    };
    let decimals = number("decimal-places", 0)?;
    if let Some(value) = e.attr_local("min-decimal-places")
        && value.parse::<u32>().ok() != Some(decimals)
    {
        return Err(
            "a minimum decimal count other than the decimal places is not implemented".into(),
        );
    }
    if number("min-integer-digits", 1)? != 1 {
        return Err(
            "scientific notation with other than one integer digit is not implemented".into(),
        );
    }
    let engineering = match number("exponent-interval", 1)? {
        1 => false,
        3 => true,
        _ => {
            return Err(
                "scientific notation with this exponent interval is not implemented".into(),
            );
        }
    };
    let forced_sign = match e.attr_local("forced-exponent-sign") {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err("invalid forced exponent sign".into()),
    };
    Ok(Piece::Scientific {
        decimals,
        exponent_digits: number("min-exponent-digits", 1)?,
        forced_sign,
        engineering,
    })
}

/// A date or time field element, by its element name.
fn field_element(e: &Element, name: &str) -> Result<Field, String> {
    if name == "am-pm" {
        reject_attributes(e, "am-pm")?;
        return Ok(Field::AmPm);
    }
    let mut long = false;
    let mut textual = false;
    for (key, value) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        match (key.rsplit(':').next(), value.as_str()) {
            (Some("style"), "long") => long = true,
            (Some("style"), "short") => {}
            (Some("textual"), "true") if name == "month" => textual = true,
            (Some("textual"), "false") if name == "month" => {}
            (Some("decimal-places"), _) if name == "seconds" => {
                return Err("fractional seconds are not implemented".into());
            }
            _ => return Err(format!("{name} attribute '{key}' is not implemented")),
        }
    }
    Ok(match name {
        "day" => Field::Day { long },
        "day-of-week" => Field::Weekday { long },
        "month" => Field::Month { long, textual },
        "year" => Field::Year { long },
        "hours" => Field::Hours { long },
        "minutes" => Field::Minutes { long },
        _ => Field::Seconds { long },
    })
}

/// The data-style element names that close a style.
fn is_style_close(local: &str) -> bool {
    matches!(
        local,
        "number-style"
            | "percentage-style"
            | "currency-style"
            | "date-style"
            | "time-style"
            | "boolean-style"
            | "text-style"
    )
}

/// A cell style as the catalog keeps it.
struct CellStyle {
    parent: Option<String>,
    data: Option<String>,
    /// Why the style cannot be ignored, or `None` when it carries only a name, family,
    /// parent, data style and presentation formatting. A style that cannot be ignored
    /// is refused where it is used.
    unsupported: Option<String>,
}

/// Why a table-cell style cannot be ignored, from the style's own element. `None` for
/// the attributes a cell style may carry: its name, family, parent, data style and
/// display name.
pub(super) fn cell_style_reason(e: &Element) -> Option<String> {
    e.attrs
        .iter()
        .find(|(k, _)| {
            !k.starts_with("xmlns")
                && !matches!(
                    k.rsplit(':').next(),
                    Some(
                        "name"
                            | "family"
                            | "parent-style-name"
                            | "data-style-name"
                            | "display-name"
                    )
                )
        })
        .map(|(k, _)| format!("carries '{k}' on the style, which the reader does not express"))
}

/// LibreOffice's extension namespace, for the elements it writes beside the standard ones.
const LIBREOFFICE_EXTENSION: &str =
    "urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0";

/// Why a child of a table-cell style cannot be ignored. Presentation formatting is
/// ignored, as the xlsx reader ignores fonts, fills and borders: the cell properties,
/// text properties and paragraph properties in [`presentation`]. Conditional formatting
/// (`style:map`) changes values by condition, and anything else is not listed, so
/// both are refused.
pub(super) fn cell_style_child_reason(e: &Element) -> Option<String> {
    let allowed: fn(&str) -> bool = match (e.ns.as_str(), e.local.as_str()) {
        (ns::ODF_STYLE, "table-cell-properties") => presentation::cell,
        (ns::ODF_STYLE, "text-properties") => presentation::text,
        (ns::ODF_STYLE, "paragraph-properties") => presentation::paragraph,
        // LibreOffice writes the theme colour of complex-script text as this element.
        (LIBREOFFICE_EXTENSION, "char-complex-color") => presentation::theme_colour,
        (ns::ODF_STYLE, "map") => {
            return Some(
                "carries conditional formatting (style:map), which changes values by condition"
                    .into(),
            );
        }
        _ => {
            return Some(format!(
                "carries <{}>, which the reader does not express",
                e.qname
            ));
        }
    };
    // `style:repeat-content="false"` is the value LibreOffice writes on every cell
    // style. It is the default, so it changes nothing and is not an authored change.
    let default_value = |k: &str, v: &str| {
        e.local == "table-cell-properties" && k == "style:repeat-content" && v == "false"
    };
    e.attrs
        .iter()
        .find(|(k, v)| !k.starts_with("xmlns") && !allowed(k) && !default_value(k, v))
        .map(|(k, _)| {
            format!(
                "carries '{k}' on <{}>, which the reader does not express",
                e.qname
            )
        })
}

/// The presentation properties the reader ignores, by qualified name. Each one sets
/// how a cell looks, never what it holds: the font, colour, fill, borders, alignment,
/// padding, wrapping, protection and shrink-to-fit. A property not listed here is not
/// ignored, so a surprise is refused rather than dropped.
mod presentation {
    pub(super) fn cell(name: &str) -> bool {
        matches!(
            name,
            "fo:background-color"
                | "fo:border"
                | "fo:border-top"
                | "fo:border-bottom"
                | "fo:border-left"
                | "fo:border-right"
                | "fo:wrap-option"
                | "style:shrink-to-fit"
                | "style:vertical-align"
                | "style:rotation-angle"
                | "style:rotation-align"
                | "style:direction"
                | "style:text-align-source"
                | "style:cell-protect"
                | "style:print-content"
                | "style:shadow"
        ) || name.starts_with("fo:padding")
            || name.starts_with("style:diagonal-")
            || name.starts_with("style:border-line-width")
    }

    pub(super) fn text(name: &str) -> bool {
        matches!(
            name,
            "fo:color"
                | "fo:background-color"
                | "fo:language"
                | "fo:country"
                | "style:language-asian"
                | "style:country-asian"
                | "style:language-complex"
                | "style:country-complex"
                | "style:use-window-font-color"
                | "style:letter-kerning"
                | "style:text-position"
                | "style:text-outline"
                | "fo:text-shadow"
        ) || name.starts_with("fo:font-")
            || name.starts_with("style:font-")
            || name.starts_with("style:text-underline-")
            || name.starts_with("style:text-overline-")
            || name.starts_with("style:text-line-through-")
    }

    /// The theme colour of a run, which names a colour and sets no value.
    pub(super) fn theme_colour(name: &str) -> bool {
        matches!(name, "loext:theme-type" | "loext:color-type")
    }

    pub(super) fn paragraph(name: &str) -> bool {
        matches!(
            name,
            "fo:text-align"
                | "fo:text-align-last"
                | "fo:text-indent"
                | "style:justify-single-word"
                | "style:text-align-source"
        ) || name.starts_with("fo:margin")
    }
}

/// The number formats of one workbook.
///
/// A data style is held as its canonical code and family, as `Ok(None)` when it
/// changes nothing about the stored value (a boolean style), or as the reason it is
/// refused. The reason is reported where a cell uses the style.
#[derive(Default)]
pub struct Catalog {
    overflow: bool,
    formats: HashMap<String, Result<Option<(String, Family)>, String>>,
    styles: HashMap<String, CellStyle>,
}

impl Catalog {
    pub fn read(&mut self, bytes: &[u8]) {
        let mut reader = Reader::new(bytes);
        let mut open: Option<Open> = None;
        // The cell style whose children are being read, until its end tag.
        let mut open_cell: Option<String> = None;
        while let Some(event) = reader.read_event() {
            if self.formats.len() > 4096 || self.styles.len() > 4096 {
                self.overflow = true;
                return;
            }
            match event {
                Event::Start(e) => {
                    if let Some(style) = open.as_mut() {
                        if let Err(why) = style.child(&e) {
                            style.reason.get_or_insert(why);
                        }
                        continue;
                    }
                    if let Some(kind) = Kind::of(&e) {
                        open = Some(Open::start(&e, kind));
                        continue;
                    }
                    if e.is(ns::ODF_STYLE, "style")
                        && e.attr_local("family") == Some("table-cell")
                        && let Some(name) = e.attr_local("name")
                    {
                        self.styles.insert(
                            name.into(),
                            CellStyle {
                                parent: e.attr_local("parent-style-name").map(str::to_string),
                                data: e.attr_local("data-style-name").map(str::to_string),
                                unsupported: cell_style_reason(&e),
                            },
                        );
                        if !e.self_closing {
                            open_cell = Some(name.to_string());
                        }
                    } else if let Some(name) = open_cell.as_ref()
                        && let Some(why) = cell_style_child_reason(&e)
                        && let Some(style) = self.styles.get_mut(name)
                    {
                        style.unsupported.get_or_insert(why);
                    }
                }
                Event::Text(text) => {
                    if let Some(buffer) = open.as_mut().and_then(|style| style.text.as_mut()) {
                        buffer.push_str(&text);
                    }
                }
                Event::End(name) => {
                    let local = name.rsplit(':').next().unwrap_or_default();
                    if local == "style" {
                        open_cell = None;
                    }
                    let Some(style) = open.as_mut() else {
                        continue;
                    };
                    if style.text.is_some() && matches!(local, "text" | "currency-symbol") {
                        style.finish_text();
                    } else if is_style_close(local) && style.local == local {
                        let finished = open.take().expect("the style is open");
                        if !finished.name.is_empty() {
                            let name = finished.name.clone();
                            self.formats.insert(name, finished.finish());
                        }
                    }
                }
            }
        }
    }

    /// The number format of a cell style, following its parents.
    ///
    /// `Ok(None)` is a style with no number format, `Ok(Some((code, family)))` one that
    /// has one, and `Err(reason)` a style that is unknown, carries a property this
    /// reader neither ignores nor expresses (such as conditional formatting), or has a
    /// format it refuses. Presentation formatting does not count as either.
    pub fn resolve(&self, name: &str) -> Result<Option<(String, Family)>, String> {
        if self.overflow {
            return Err("the workbook has more than 4096 number or cell styles".into());
        }
        let mut data = None;
        let mut current = Some(name);
        let mut seen = HashSet::new();
        while let Some(style_name) = current {
            if !seen.insert(style_name) || seen.len() > 64 {
                return Err(format!(
                    "cell style '{name}' inherits in a cycle or too deeply"
                ));
            }
            let Some(style) = self.styles.get(style_name) else {
                return Err(format!("cell style '{style_name}' is not defined"));
            };
            if let Some(why) = &style.unsupported {
                return Err(format!("cell style '{style_name}' {why}"));
            }
            // The nearest data style wins, as it does for inherited formatting.
            if data.is_none() {
                data = style.data.as_deref();
            }
            current = style.parent.as_deref();
        }
        match data {
            None => Ok(None),
            Some(data) => match self.formats.get(data) {
                Some(result) => result.clone(),
                None => Err(format!("number format '{data}' is not defined")),
            },
        }
    }
}

#[cfg(test)]
mod tests;
