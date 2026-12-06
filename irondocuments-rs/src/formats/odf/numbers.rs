// SPDX-License-Identifier: AGPL-3.0-or-later
//! Number formats for OpenDocument data styles, and the format codes the model keeps.
//!
//! A cell's format is one Excel-style code (`Cell::number_format`), the same string
//! xlsx stores. This module is the one place that says which codes are expressible
//! and how each maps to an ODS data style, in both directions:
//!
//! - [`parse_code`] reads a code into [`Piece`]s and refuses anything it cannot
//!   express exactly: conditions, colours, scientific notation with other than one
//!   integer digit, elapsed time, text formats and the rest. Fractions (`# ?/?`,
//!   `# ??/16`, `0/100`), `?` digit placeholders and `*` repeat-fill are expressed.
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
/// Most numerator digits a fraction may show.
const MAX_NUMERATOR_DIGITS: u32 = 3;
/// Most digits a variable denominator may have: `?` or `??`, up to 99.
const MAX_DENOMINATOR_DIGITS: u32 = 2;
/// Largest fixed denominator a fraction may have.
const MAX_FIXED_DENOMINATOR: u32 = 999;

/// One part of a format, in display order.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Text shown as written.
    Literal(String),
    /// The numeric body: at least `min_int` integer digits (grouped as `#,##0` when
    /// `grouping`), then `decimals` places.
    ///
    /// `blanks` of the integer digits are `?` placeholders: a position with no digit to
    /// show is a space, not a zero. The decimals run from `min_decimals` to `decimals`
    /// places; when `blank_decimals` (a `?` after the zeros), the places past the last
    /// non-zero digit are spaces, so the decimals stay aligned.
    Number {
        min_int: u32,
        blanks: u32,
        grouping: bool,
        decimals: u32,
        min_decimals: u32,
        blank_decimals: bool,
    },
    /// A fraction, `# ?/?`, `# ??/16` or `0/100`. `whole` is the minimum digits of the
    /// whole part (`#` is 0, `0` is 1), or `None` when the fraction is improper and has
    /// no whole part. `numerator` is the numerator's digit count, and `zeros` writes a
    /// `0` numerator rather than a `?`.
    Fraction {
        whole: Option<u32>,
        numerator: u32,
        zeros: bool,
        denominator: Denominator,
    },
    /// Repeat-fill: `*c` repeats the character `c` to fill the cell's width. OpenDocument
    /// writes it as `number:fill-character`. Without a width it shows nothing, as
    /// LibreOffice's text of the cell does.
    Fill(char),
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

/// The denominator of a fraction: the digits of a variable one (`?` placeholders, which
/// find the nearest fraction with that many digits), or a fixed one (`/8`, `/100`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denominator {
    /// `?` or `??`: one or two digits, the largest denominator being 9 or 99.
    Digits(u32),
    /// A fixed denominator, which the fraction keeps even when it reduces.
    Fixed(u32),
}

/// A date or time field. `long` is the two-digit or full-name form.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Field {
    Day {
        long: bool,
    },
    Weekday {
        long: bool,
    },
    Month {
        long: bool,
        textual: bool,
    },
    Year {
        long: bool,
    },
    Hours {
        long: bool,
    },
    /// Elapsed hours, `[h]` or `[hh]`: the whole hours past 24 that a time totals.
    Elapsed {
        long: bool,
    },
    Minutes {
        long: bool,
    },
    /// Seconds, with `decimals` places after the point (`ss.0`).
    Seconds {
        long: bool,
        decimals: u32,
    },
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

/// Whether the pieces show only text: literals, blanks and repeat-fills. Such a section
/// shows no number, so it is not checked as a number format.
fn text_only(pieces: &[Piece]) -> bool {
    pieces
        .iter()
        .all(|p| matches!(p, Piece::Literal(_) | Piece::Blank(_) | Piece::Fill(_)))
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
    matches!(
        before,
        Some(Piece::Field(Field::Hours { .. } | Field::Elapsed { .. }))
    ) || matches!(after, Some(Piece::Field(Field::Seconds { .. })))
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
    let mut elapsed = false;
    for piece in pieces {
        match piece {
            Piece::Literal(text) => check_text(text)?,
            Piece::Number {
                min_int,
                blanks,
                grouping,
                decimals,
                ..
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
                if *grouping && *blanks > 0 {
                    return Err("grouping with digit placeholders '?' is not implemented".into());
                }
                if *decimals > MAX_DECIMALS {
                    return Err("more than 6 decimal places are not implemented".into());
                }
            }
            Piece::Fraction {
                whole,
                numerator,
                denominator,
                ..
            } => {
                numbers += 1;
                if whole.is_some_and(|digits| digits > MAX_INTEGER_DIGITS) {
                    return Err("more than 16 integer digits are not implemented".into());
                }
                if *numerator == 0 || *numerator > MAX_NUMERATOR_DIGITS {
                    return Err("fractions need 1 to 3 numerator digits".into());
                }
                match denominator {
                    Denominator::Digits(digits)
                        if *digits == 0 || *digits > MAX_DENOMINATOR_DIGITS =>
                    {
                        return Err("fractions need 1 or 2 denominator digits".into());
                    }
                    Denominator::Fixed(value) if *value == 0 || *value > MAX_FIXED_DENOMINATOR => {
                        return Err("a fixed denominator above 999 is not implemented".into());
                    }
                    _ => {}
                }
            }
            Piece::Fill(_) => {}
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
            Piece::Field(Field::Elapsed { .. }) => {
                elapsed = true;
                time = true;
            }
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
        if elapsed && date {
            return Err("elapsed hours cannot be shown with a date".into());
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
        ('s', 1) => Field::Seconds {
            long: false,
            decimals: 0,
        },
        ('s', 2) => Field::Seconds {
            long: true,
            decimals: 0,
        },
        _ => {
            return Err(format!(
                "the format field '{}' is not implemented",
                letter.to_string().repeat(run)
            ));
        }
    })
}

/// The digit placeholder run `#,##0.00`-style, starting at a `#`, `0` or `?`.
///
/// A `?` is a digit placeholder that shows a space where there is no digit. In the
/// integer part the `?`s come first (`??0.00`); in the decimals the zeros come first and
/// the `?`s last (`0.0??`), and a `?` place shows a space when its digit is zero.
fn parse_number(token: &str) -> Result<Piece, String> {
    let (int, frac) = match token.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (token, None),
    };
    let (decimals, min_decimals, blank_decimals) = match frac {
        None => (0, 0, false),
        Some("") => return Err("a decimal point needs digits after it".into()),
        Some(frac) if frac.contains('.') => {
            return Err("more than one decimal point is not implemented".into());
        }
        Some(frac) if frac.contains('#') => {
            return Err("optional decimal places (#) are not implemented".into());
        }
        Some(frac) if frac.bytes().all(|b| b == b'0') => {
            (frac.len() as u32, frac.len() as u32, false)
        }
        Some(frac) => {
            let zeros = frac.bytes().take_while(|&b| b == b'0').count();
            if frac[zeros..].bytes().all(|b| b == b'?') {
                (frac.len() as u32, zeros as u32, true)
            } else {
                return Err(format!(
                    "digit placeholders '?' must follow the zeros of the decimals: '{token}'"
                ));
            }
        }
    };
    let (min_int, blanks, grouping) = if int == "#,##0" {
        (1, 0, true)
    } else if !int.is_empty() && int.bytes().all(|b| b == b'0') {
        (int.len() as u32, 0, false)
    } else if !int.is_empty() && int.bytes().all(|b| b == b'#') {
        // An optional digit: `#` shows nothing for zero, and `#.00` shows `.50` for a half.
        (0, 0, false)
    } else if !int.is_empty() && int.contains('?') {
        let marks = int.bytes().take_while(|&b| b == b'?').count();
        if int[marks..].bytes().all(|b| b == b'0') {
            ((int.len()) as u32, marks as u32, false)
        } else {
            return Err(format!(
                "digit placeholders '?' must come before the digits of the integer part: '{token}'"
            ));
        }
    } else {
        return Err(format!("the digit pattern '{token}' is not implemented"));
    };
    Ok(Piece::Number {
        min_int,
        blanks,
        grouping,
        decimals,
        min_decimals,
        blank_decimals,
    })
}

/// Reads a fraction from its numerator token, which ends at the `/` at `slash`, and its
/// denominator, and pushes it. A whole part is the number and the one space before the
/// numerator (`# ?/?`); otherwise the fraction is improper.
fn push_fraction(
    pieces: &mut Vec<Piece>,
    numerator: &str,
    chars: &[char],
    slash: usize,
) -> Result<usize, String> {
    let (numerator, zeros) = match numerator {
        "0" => (1, true),
        token if !token.is_empty() && token.bytes().all(|b| b == b'?') => {
            (token.len() as u32, false)
        }
        token => {
            return Err(format!(
                "the fraction numerator '{token}' is not implemented: use '?' or '0' digits"
            ));
        }
    };
    let end = chars[slash + 1..]
        .iter()
        .position(|c| !matches!(c, '?' | '0'..='9'))
        .map_or(chars.len(), |p| slash + 1 + p);
    let token: String = chars[slash + 1..end].iter().collect();
    let denominator = if token.is_empty() {
        return Err("a fraction needs a denominator".into());
    } else if token.bytes().all(|b| b == b'?') {
        Denominator::Digits(token.len() as u32)
    } else if token.bytes().all(|b| b.is_ascii_digit()) && !token.starts_with('0') {
        match token.parse::<u32>() {
            Ok(value) if value <= MAX_FIXED_DENOMINATOR => Denominator::Fixed(value),
            _ => return Err("a fixed denominator above 999 is not implemented".into()),
        }
    } else {
        return Err(format!(
            "the fraction denominator '{token}' is not implemented: use '?' or digits"
        ));
    };
    // The whole part: a number with no decimals or grouping, then one literal space.
    let whole = match (
        pieces.len().checked_sub(2).map(|at| &pieces[at]),
        pieces.last(),
    ) {
        (
            Some(Piece::Number {
                min_int,
                blanks: 0,
                grouping: false,
                decimals: 0,
                ..
            }),
            Some(Piece::Literal(space)),
        ) if space == " " => {
            let min_int = *min_int;
            pieces.truncate(pieces.len() - 2);
            Some(min_int)
        }
        _ if matches!(pieces.last(), Some(Piece::Number { .. })) => {
            return Err("a fraction needs a space after its whole part".into());
        }
        _ => None,
    };
    pieces.push(Piece::Fraction {
        whole,
        numerator,
        zeros,
        denominator,
    });
    Ok(end)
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

/// `[h]` or `[hh]` at `at`: whether the field is two digits, and how many characters
/// the bracket takes. Elapsed hours are the only bracketed time field read.
fn elapsed_hours_at(chars: &[char], at: usize) -> Option<(bool, usize)> {
    if chars.get(at) != Some(&'[') {
        return None;
    }
    let run = chars[at + 1..]
        .iter()
        .take_while(|c| c.eq_ignore_ascii_case(&'h'))
        .count();
    (matches!(run, 1 | 2) && chars.get(at + 1 + run) == Some(&']')).then_some((run == 2, run + 2))
}

/// Whether the text after a `[` is an elapsed-hours bracket, `h]` or `hh]`.
fn elapsed_bracket(after: &str) -> bool {
    let run = after
        .bytes()
        .take_while(|b| b.eq_ignore_ascii_case(&b'h'))
        .count();
    matches!(run, 1 | 2) && after.as_bytes().get(run) == Some(&b']')
}

/// Parses an Excel-style format code into pieces, refusing what it cannot express.
fn parse_pieces(code: &str) -> Result<Vec<Piece>, String> {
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
        } else if let Some((long, width)) = elapsed_hours_at(&chars, at) {
            pieces.push(Piece::Field(Field::Elapsed { long }));
            at += width;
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
        } else if c == '#' || c == '0' || c == '?' {
            let end = chars[at..]
                .iter()
                .position(|x| !matches!(x, '#' | '0' | '?' | ',' | '.'))
                .map_or(chars.len(), |p| at + p);
            let token: String = chars[at..end].iter().collect();
            if chars.get(end) == Some(&'/') {
                at = push_fraction(&mut pieces, &token, &chars, end)?;
            } else if matches!(chars.get(end), Some('E' | 'e'))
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
        } else if c == '.'
            && chars.get(at + 1) == Some(&'0')
            && matches!(
                pieces.last(),
                Some(Piece::Field(Field::Seconds { decimals: 0, .. }))
            )
        {
            // `ss.0`: the zeros after a seconds field are its decimal places.
            let run = chars[at + 1..].iter().take_while(|&&x| x == '0').count();
            if run > MAX_DECIMALS as usize {
                return Err("more than 6 decimal places are not implemented".into());
            }
            if let Some(Piece::Field(Field::Seconds { decimals, .. })) = pieces.last_mut() {
                *decimals = run as u32;
            }
            at += 1 + run;
        } else if c == '.' || c == ',' || bare(c) {
            // Outside a digit run, a dot or comma is ordinary text.
            pieces.push(Piece::Literal(c.to_string()));
            at += 1;
        } else if c == '*' {
            // `*c` repeats `c`; `*\c` is the same, with `c` escaped.
            let escaped = chars.get(at + 1) == Some(&'\\');
            let fill = *chars
                .get(at + if escaped { 2 } else { 1 })
                .ok_or("a repeat-fill '*' needs a character after it")?;
            check_text(&fill.to_string())?;
            pieces.push(Piece::Fill(fill));
            at += if escaped { 3 } else { 2 };
        } else if c == ';' {
            return Err("format sections separated by ';' are not implemented".into());
        } else {
            return Err(format!("the format character '{c}' is not implemented"));
        }
    }
    let mut pieces = merge(pieces);
    read_minutes(&mut pieces);
    Ok(pieces)
}

/// Reads one format code of a single section into [`Piece`]s, refusing what it cannot
/// express. A code with `;` sections is read by [`parse_sections`].
pub fn parse_code(code: &str) -> Result<Vec<Piece>, String> {
    let pieces = parse_pieces(code)?;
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
        Field::Elapsed { long: false } => "[h]",
        Field::Elapsed { long: true } => "[hh]",
        Field::Minutes { long: false } => "m",
        Field::Minutes { long: true } => "mm",
        Field::Seconds { long: false, .. } => "s",
        Field::Seconds { long: true, .. } => "ss",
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
                blanks,
                grouping,
                decimals,
                min_decimals,
                blank_decimals,
            } => {
                if *grouping {
                    out.push_str("#,##0");
                } else if *min_int == 0 {
                    out.push('#');
                } else {
                    out.extend(std::iter::repeat_n('?', *blanks as usize));
                    out.extend(std::iter::repeat_n('0', (*min_int - *blanks) as usize));
                }
                if *decimals > 0 {
                    out.push('.');
                    if *blank_decimals {
                        out.extend(std::iter::repeat_n('0', *min_decimals as usize));
                        out.extend(std::iter::repeat_n(
                            '?',
                            (*decimals - *min_decimals) as usize,
                        ));
                    } else {
                        out.extend(std::iter::repeat_n('0', *decimals as usize));
                    }
                }
            }
            Piece::Fraction {
                whole,
                numerator,
                zeros,
                denominator,
            } => {
                match whole {
                    Some(0) => out.push('#'),
                    Some(digits) => out.extend(std::iter::repeat_n('0', *digits as usize)),
                    None => {}
                }
                if whole.is_some() {
                    out.push(' ');
                }
                if *zeros {
                    out.push('0');
                } else {
                    out.extend(std::iter::repeat_n('?', *numerator as usize));
                }
                out.push('/');
                match denominator {
                    Denominator::Digits(digits) => {
                        out.extend(std::iter::repeat_n('?', *digits as usize));
                    }
                    Denominator::Fixed(value) => out.push_str(&value.to_string()),
                }
            }
            Piece::Fill(c) => {
                out.push('*');
                out.push(*c);
            }
            Piece::Percent => out.push('%'),
            Piece::Field(Field::Seconds { long, decimals }) => {
                out.push_str(if *long { "ss" } else { "s" });
                if *decimals > 0 {
                    out.push('.');
                    out.extend(std::iter::repeat_n('0', *decimals as usize));
                }
            }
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

/// A comparison that selects a conditional section, as in `[>100]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
}

impl Op {
    /// The spelling in a format code, and after `value()` in an OpenDocument condition.
    fn code(self) -> &'static str {
        match self {
            Op::Lt => "<",
            Op::Le => "<=",
            Op::Gt => ">",
            Op::Ge => ">=",
            Op::Eq => "=",
        }
    }
}

/// A section's condition: the value compared with `bound`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Condition {
    pub op: Op,
    pub bound: f64,
}

impl Condition {
    fn holds(self, value: f64) -> bool {
        match self.op {
            Op::Lt => value < self.bound,
            Op::Le => value <= self.bound,
            Op::Gt => value > self.bound,
            Op::Ge => value >= self.bound,
            Op::Eq => value == self.bound,
        }
    }
}

/// One section of a format: the condition that selects it (if any), its colour name
/// (`Red` for `[Red]`), and what it shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub condition: Option<Condition>,
    pub colour: Option<&'static str>,
    pub pieces: Vec<Piece>,
}

/// The colours a format code may name, with the value OpenDocument stores for each.
const COLOURS: [(&str, &str); 8] = [
    ("Black", "#000000"),
    ("Blue", "#0000ff"),
    ("Cyan", "#00ffff"),
    ("Green", "#00ff00"),
    ("Magenta", "#ff00ff"),
    ("Red", "#ff0000"),
    ("White", "#ffffff"),
    ("Yellow", "#ffff00"),
];

fn colour_named(name: &str) -> Option<&'static str> {
    COLOURS
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(known, _)| *known)
}

fn colour_hex(name: &str) -> &'static str {
    COLOURS
        .iter()
        .find(|(known, _)| *known == name)
        .map_or("#000000", |(_, hex)| *hex)
}

fn colour_for_hex(hex: &str) -> Option<&'static str> {
    COLOURS
        .iter()
        .find(|(_, known)| known.eq_ignore_ascii_case(hex))
        .map(|(name, _)| *name)
}

/// Splits a code at its `;` section separators, outside quotes, escapes and brackets.
fn split_sections(code: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let (mut quoted, mut bracketed, mut escaped) = (false, false, false);
    for (at, c) in code.char_indices() {
        if escaped {
            escaped = false;
        } else if quoted {
            quoted = c != '"';
        } else {
            match c {
                '\\' => escaped = true,
                '"' => quoted = true,
                '[' => bracketed = true,
                ']' => bracketed = false,
                ';' if !bracketed => {
                    parts.push(&code[start..at]);
                    start = at + 1;
                }
                _ => {}
            }
        }
    }
    if quoted {
        return Err("a quoted text is not closed".into());
    }
    parts.push(&code[start..]);
    Ok(parts)
}

/// Reads the colour and condition brackets at the start of one section, and returns
/// the rest. A currency bracket (`[$...]`) is left for the body.
fn section_head(part: &str) -> Result<(Option<Condition>, Option<&'static str>, &str), String> {
    let mut rest = part;
    let mut condition = None;
    let mut colour = None;
    while let Some(after) = rest.strip_prefix('[') {
        if after.starts_with('$') || elapsed_bracket(after) {
            break;
        }
        let close = after.find(']').ok_or("a bracket is not closed")?;
        let inner = after[..close].trim();
        rest = &after[close + 1..];
        if let Some(name) = colour_named(inner) {
            if colour.replace(name).is_some() {
                return Err("a section names two colours".into());
            }
        } else if inner.starts_with("<>") {
            return Err("a not-equal condition is not implemented".into());
        } else if let Some((op, digits)) = [
            ("<=", Op::Le),
            (">=", Op::Ge),
            (">", Op::Gt),
            ("<", Op::Lt),
            ("=", Op::Eq),
        ]
        .into_iter()
        .find_map(|(prefix, op)| inner.strip_prefix(prefix).map(|digits| (op, digits)))
        {
            if condition.is_some() {
                return Err("a section has two conditions".into());
            }
            let bound = digits
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|b| b.is_finite())
                .ok_or("a condition needs a finite number")?;
            condition = Some(Condition { op, bound });
        } else {
            return Err(format!("the format code '[{inner}]' is not implemented"));
        }
    }
    Ok((condition, colour, rest))
}

/// Refuses section shapes the model does not express. Two sections: none, or a
/// condition on the first. Three: none, or conditions on the first two. Four: none,
/// with the text placeholder in the fourth section and only there.
fn validate_sections(sections: &[Section]) -> Result<(), String> {
    if sections.len() > 4 {
        return Err("a format has at most four sections".into());
    }
    if sections.len() == 1 {
        if sections[0].condition.is_some() {
            return Err(
                "a single conditional section is not implemented: values outside it have no section"
                    .into(),
            );
        }
        return Ok(());
    }
    let conditions: Vec<bool> = sections.iter().map(|s| s.condition.is_some()).collect();
    let texts: Vec<bool> = sections
        .iter()
        .map(|s| s.pieces.iter().any(|p| matches!(p, Piece::Text)))
        .collect();
    match sections.len() {
        2 if conditions != [false, false] && conditions != [true, false] => {
            return Err("with two sections, only the first may have a condition".into());
        }
        3 if conditions != [false, false, false] && conditions != [true, true, false] => {
            return Err(
                "with three sections, the conditions must be on the first two, or on none".into(),
            );
        }
        4 => {
            if conditions.iter().any(|c| *c) {
                return Err("conditions with four sections are not implemented".into());
            }
            if !texts[3] || texts[..3].iter().any(|t| *t) {
                return Err(
                    "a four-section format needs its text placeholder in the fourth section only"
                        .into(),
                );
            }
        }
        _ => {}
    }
    if sections.len() < 4 && texts.iter().any(|t| *t) {
        return Err("a text placeholder in a section is only supported in a fourth section".into());
    }
    for section in sections {
        if section.pieces.iter().any(|p| matches!(p, Piece::Field(_))) {
            return Err("date and time sections are not implemented".into());
        }
        if section
            .pieces
            .iter()
            .any(|p| matches!(p, Piece::Percent | Piece::Scientific { .. }))
        {
            return Err("percent and scientific sections are not implemented".into());
        }
        if section
            .pieces
            .iter()
            .any(|p| matches!(p, Piece::Fraction { .. }))
        {
            return Err("fraction sections are not implemented".into());
        }
    }
    Ok(())
}

/// Reads a format code into its sections. One section is a code as [`parse_code`]
/// reads it, with an optional colour or condition. Two to four sections are separated
/// by `;`; each shows a number, except that a section of literal text alone is allowed
/// (LibreOffice writes a zero section as its literal, such as `"-"`).
pub fn parse_sections(code: &str) -> Result<Vec<Section>, String> {
    let parts = split_sections(code)?;
    if parts.len() > 4 {
        return Err("a format has at most four sections".into());
    }
    let mut sections = Vec::with_capacity(parts.len());
    for part in &parts {
        let (condition, colour, body) = section_head(part)?;
        if body.is_empty() && parts.len() > 1 {
            return Err("an empty format section is not implemented".into());
        }
        let pieces = if parts.len() == 1 {
            parse_code(body)?
        } else {
            let pieces = parse_pieces(body)?;
            if !text_only(&pieces) {
                validate(&pieces)?;
            }
            pieces
        };
        sections.push(Section {
            condition,
            colour,
            pieces,
        });
    }
    validate_sections(&sections)?;
    Ok(sections)
}

/// The canonical code of a format with sections. A single section without a colour or
/// condition is exactly [`render_code`] of its pieces.
pub fn render_sections(sections: &[Section]) -> String {
    sections
        .iter()
        .map(|section| {
            let mut out = String::new();
            if let Some(colour) = section.colour {
                out.push('[');
                out.push_str(colour);
                out.push(']');
            }
            if let Some(condition) = section.condition {
                out.push_str(&format!("[{}{}]", condition.op.code(), condition.bound));
            }
            out.push_str(&render_code(&section.pieces));
            out
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// How the section that shows a value shows its sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    /// The value with its own sign. A single section does this.
    Own,
    /// The absolute value, unsigned. The section writes its own sign, if it has one.
    Absolute,
    /// A minus sign, then the absolute value. A conditional section does this for a
    /// negative value, unless the section writes its own minus sign.
    Minus,
}

/// Whether a section writes a minus sign itself, as its literal text.
fn writes_minus(section: &Section) -> bool {
    section
        .pieces
        .iter()
        .any(|p| matches!(p, Piece::Literal(text) if text.contains('-')))
}

/// The section that shows `value`, and how it shows the sign. These are the rules
/// LibreOffice applies, and the model keeps them:
/// - One section shows every value with its own sign.
/// - Two sections without conditions: `>= 0` takes the first, the rest the second.
/// - Three sections without conditions: `> 0`, `< 0`, and the third takes zero.
/// - Conditions on the first (and second) section: the first whose condition holds
///   takes the value, with a minus sign when it is negative; the last section takes
///   the rest, unsigned.
pub fn select(sections: &[Section], value: f64) -> (usize, Sign) {
    if sections.len() == 1 {
        return (0, Sign::Own);
    }
    if sections[0].condition.is_some() {
        for (index, section) in sections.iter().enumerate().take(sections.len() - 1) {
            if let Some(condition) = section.condition
                && condition.holds(value)
            {
                // A section that writes its own minus sign, as `-0` does, is not given one.
                let sign = if value < 0.0 && !writes_minus(section) {
                    Sign::Minus
                } else {
                    Sign::Absolute
                };
                return (index, sign);
            }
        }
        return (sections.len() - 1, Sign::Absolute);
    }
    let index = match sections.len() {
        2 => usize::from(value < 0.0),
        _ if value > 0.0 => 0,
        _ if value < 0.0 => 1,
        _ => 2,
    };
    (index, Sign::Absolute)
}

/// The OpenDocument data styles for a format with sections: the base style `name`, and
/// `{name}P{n}` for each section it selects. The shape is the one LibreOffice writes for
/// the same format: the base's `style:map` children name the section styles, with
/// `value()>=0` for two sections, `value()>0` and `value()<0` for three, and a text style
/// with three maps for four. A single section without a colour or condition is the plain
/// style from [`ods_style_xml`].
pub fn ods_sections_xml(name: &str, sections: &[Section]) -> Result<String, String> {
    if let [section] = sections {
        if section.condition.is_some() {
            return Err("a single conditional section is not implemented".into());
        }
        let xml = ods_style_xml(name, &section.pieces)?;
        return Ok(match section.colour {
            None => xml,
            Some(colour) => {
                let at = xml.find('>').map_or(0, |i| i + 1);
                format!(
                    "{}<style:text-properties fo:color=\"{}\"/>{}",
                    &xml[..at],
                    colour_hex(colour),
                    &xml[at..]
                )
            }
        });
    }
    let zero = |op| Condition { op, bound: 0.0 };
    let (base, maps): (&Section, Vec<(Condition, &Section)>) = match sections {
        [a, b] => (b, vec![(a.condition.unwrap_or(zero(Op::Ge)), a)]),
        [a, b, c] => (
            c,
            vec![
                (a.condition.unwrap_or(zero(Op::Gt)), a),
                (b.condition.unwrap_or(zero(Op::Lt)), b),
            ],
        ),
        [a, b, c, d] => (
            d,
            vec![(zero(Op::Gt), a), (zero(Op::Lt), b), (zero(Op::Eq), c)],
        ),
        _ => return Err("a format has at most four sections".into()),
    };
    let element = if sections.len() == 4 {
        "number:text-style"
    } else {
        "number:number-style"
    };
    let mut names = Vec::new();
    let mut styles = String::new();
    for (index, (condition, section)) in maps.iter().enumerate() {
        let apply = format!("{name}P{index}");
        let test = format!("value(){}{}", condition.op.code(), condition.bound);
        names.push((test, apply.clone()));
        styles.push_str(&section_xml(
            "number:number-style",
            &apply,
            section,
            &[],
            true,
        ));
    }
    let mut xml = section_xml(element, name, base, &names, false);
    xml.push_str(&styles);
    Ok(xml)
}

/// One data style of a section: its colour, its pieces, and its conditional maps.
fn section_xml(
    element: &str,
    name: &str,
    section: &Section,
    maps: &[(String, String)],
    volatile: bool,
) -> String {
    let volatile = if volatile {
        " style:volatile=\"true\""
    } else {
        ""
    };
    let mut xml = format!("<{element} style:name=\"{name}\"{volatile}>");
    if let Some(colour) = section.colour {
        xml.push_str(&format!(
            "<style:text-properties fo:color=\"{}\"/>",
            colour_hex(colour)
        ));
    }
    for piece in &section.pieces {
        xml.push_str(&piece_xml(piece));
    }
    for (condition, apply) in maps {
        xml.push_str(&format!(
            "<style:map style:condition=\"{}\" style:apply-style-name=\"{apply}\"/>",
            crate::xml::escape(condition)
        ));
    }
    xml.push_str(&format!("</{element}>"));
    xml
}

/// A condition as OpenDocument writes it, `value()>100`, read back as a [`Condition`].
fn odf_condition(text: &str) -> Result<Condition, String> {
    let rest = text
        .strip_prefix("value()")
        .ok_or_else(|| format!("condition '{text}' does not test the value"))?;
    for (prefix, op) in [
        ("<=", Op::Le),
        (">=", Op::Ge),
        (">", Op::Gt),
        ("<", Op::Lt),
        ("=", Op::Eq),
    ] {
        if let Some(digits) = rest.strip_prefix(prefix) {
            let bound = digits
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|b| b.is_finite())
                .ok_or_else(|| format!("condition '{text}' needs a finite number"))?;
            return Ok(Condition { op, bound });
        }
    }
    Err(format!("the conditional style '{text}' is not implemented"))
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
    // Elapsed hours do not wrap at 24: the style says so, as LibreOffice writes it.
    let elapsed = pieces
        .iter()
        .any(|piece| matches!(piece, Piece::Field(Field::Elapsed { .. })));
    let truncate = match elapsed {
        true => " number:truncate-on-overflow=\"false\"",
        false => "",
    };
    let mut xml = format!("<{element} style:name=\"{name}\"{truncate}>");
    for piece in pieces {
        xml.push_str(&piece_xml(piece));
    }
    xml.push_str(&format!("</{element}>"));
    Ok(xml)
}

/// One piece as OpenDocument writes it inside a data style.
fn piece_xml(piece: &Piece) -> String {
    match piece {
        Piece::Literal(text) => format!("<number:text>{}</number:text>", crate::xml::escape(text)),
        Piece::Number {
            min_int,
            blanks,
            grouping,
            decimals,
            min_decimals,
            blank_decimals,
        } => format!(
            "<number:number number:decimal-places=\"{decimals}\" number:min-decimal-places=\"{min_decimals}\" number:min-integer-digits=\"{min_int}\"{}{}{}/>",
            // LibreOffice writes grouping only when it is on; the default is off.
            if *grouping {
                " number:grouping=\"true\""
            } else {
                ""
            },
            // `?` places show a space for a missing digit, as LibreOffice writes them.
            if *blanks > 0 {
                format!(" loext:max-blank-integer-digits=\"{blanks}\"")
            } else {
                String::new()
            },
            if *blank_decimals {
                " number:decimal-replacement=\" \""
            } else {
                ""
            }
        ),
        Piece::Fraction {
            whole,
            numerator,
            zeros,
            denominator,
        } => {
            // The shape LibreOffice writes: a whole part has `min-integer-digits`, and an
            // improper fraction has none. The space after the whole part is implied.
            let whole = match whole {
                Some(digits) => format!(" number:min-integer-digits=\"{digits}\""),
                None => String::new(),
            };
            let zeros = if *zeros {
                " loext:zeros-numerator-digits=\"1\""
            } else {
                ""
            };
            let denominator = match denominator {
                Denominator::Digits(digits) => format!(
                    " number:min-denominator-digits=\"{digits}\" number:max-denominator-value=\"{}\"",
                    10u32.pow(*digits) - 1
                ),
                Denominator::Fixed(value) => format!(" number:denominator-value=\"{value}\""),
            };
            format!(
                "<number:fraction{whole} number:min-numerator-digits=\"{numerator}\" loext:max-numerator-digits=\"{numerator}\"{zeros}{denominator}/>"
            )
        }
        Piece::Fill(c) => format!(
            "<number:fill-character>{}</number:fill-character>",
            crate::xml::escape(&c.to_string())
        ),
        Piece::Percent => "<number:text>%</number:text>".into(),
        Piece::Field(field) => field_xml(*field),
        Piece::Text => "<number:text-content/>".into(),
        Piece::Blank(width) => format!(
            "<number:text loext:blank-width-char=\"{}\"> </number:text>",
            crate::xml::escape(&width.to_string())
        ),
        Piece::Scientific {
            decimals,
            exponent_digits,
            forced_sign,
            engineering,
        } => format!(
            "<number:scientific-number number:decimal-places=\"{decimals}\" loext:min-decimal-places=\"{decimals}\" number:min-integer-digits=\"1\" number:min-exponent-digits=\"{exponent_digits}\" loext:exponent-interval=\"{}\" loext:forced-exponent-sign=\"{forced_sign}\"/>",
            if *engineering { 3 } else { 1 }
        ),
    }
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
        Field::Hours { long } | Field::Elapsed { long } => {
            format!("<number:hours{}/>", style(long))
        }
        Field::Minutes { long } => format!("<number:minutes{}/>", style(long)),
        Field::Seconds { long, decimals } => format!(
            "<number:seconds{}{}/>",
            style(long),
            match decimals {
                0 => String::new(),
                _ => format!(" number:decimal-places=\"{decimals}\""),
            }
        ),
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
    /// Whether a `number:fill-character` is being read; its text is in `text`.
    fill: bool,
    /// Whether a `number:boolean` child was seen.
    boolean: bool,
    /// The colour of the style's `style:text-properties`, as its format name.
    colour: Option<&'static str>,
    /// The `style:map` children: each condition and the style it applies.
    maps: Vec<(String, String)>,
    /// The style says `truncate-on-overflow="false"`: its hours are elapsed hours.
    elapsed: bool,
    /// The `number:language` and `number:country` of the style. An empty currency symbol
    /// stands for the currency of this locale.
    locale: Option<(String, String)>,
    /// The style carries a `number:language` or a `number:country`, or both.
    located: bool,
    /// The currency symbol element names a locale of its own.
    symbol_located: bool,
    /// The empty currency symbol was read as `$`, because the file names no locale for it.
    assumed: bool,
}

/// The import note for a currency symbol that the file does not store.
///
/// An empty `number:currency-symbol` with no locale on its style or on the symbol names
/// no currency. LibreOffice then shows the machine's default currency, so the reader
/// reads it as `$` and says so.
pub const ASSUMED_SYMBOL_NOTE: &str = "currency symbol not stored in the file; assumed $";

/// The symbol an empty `number:currency-symbol` stands for, by the locale of its style.
///
/// LibreOffice shows an empty symbol as the currency of the style's locale, and reads the
/// locale from the style's `number:language` and `number:country`, not from the symbol.
/// This table holds the locales whose symbol LibreOffice shows as the current currency,
/// with the symbols it shows. The euro countries are here although LibreOffice 26.8 shows
/// their former currencies for an empty symbol (DM, F, ₤, ₧, fl, öS); the file means the
/// euro in the sense of the table, so the difference is noted rather than copied.
/// A locale not listed is refused by name.
fn locale_currency(language: &str, country: &str) -> Option<&'static str> {
    const TABLE: [(&str, &str, &str); 19] = [
        ("en", "US", "$"),
        ("en", "CA", "$"),
        ("en", "AU", "$"),
        ("en", "GB", "£"),
        ("en", "IN", "₹"),
        ("de", "DE", "€"),
        ("de", "AT", "€"),
        ("de", "CH", "CHF"),
        ("fr", "FR", "€"),
        ("it", "IT", "€"),
        ("es", "ES", "€"),
        ("nl", "NL", "€"),
        ("ja", "JP", "¥"),
        ("zh", "CN", "¥"),
        ("ko", "KR", "₩"),
        ("pt", "BR", "R$"),
        ("ru", "RU", "₽"),
        ("sv", "SE", "kr"),
        ("pl", "PL", "zł"),
    ];
    TABLE
        .iter()
        .find(|(l, c, _)| l.eq_ignore_ascii_case(language) && c.eq_ignore_ascii_case(country))
        .map(|(_, _, symbol)| *symbol)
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
            fill: false,
            boolean: false,
            colour: None,
            maps: Vec::new(),
            elapsed: e.attr_local("truncate-on-overflow") == Some("false"),
            locale: match (e.attr_local("language"), e.attr_local("country")) {
                (Some(language), Some(country)) => Some((language.into(), country.into())),
                _ => None,
            },
            located: e.attr_local("language").is_some() || e.attr_local("country").is_some(),
            symbol_located: false,
            assumed: false,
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
        } else if e.is(NUMBER, "fraction") {
            if self.kind != Kind::Number {
                return Err(format!("a fraction in a {} is not implemented", self.local));
            }
            self.pieces.push(fraction_element(e)?);
        } else if e.is(NUMBER, "fill-character") {
            if !matches!(self.kind, Kind::Number | Kind::Percent | Kind::Currency) {
                return Err(format!(
                    "a repeat-fill in a {} is not implemented",
                    self.local
                ));
            }
            reject_attributes(e, "fill-character")?;
            self.fill = true;
            self.text = Some(String::new());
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
                        // One character, which LibreOffice may follow with digits that
                        // tell two blanks of the same character apart (`)1`).
                        let mut chars = value.chars();
                        match chars.next() {
                            Some(c) if chars.all(|d| d.is_ascii_digit()) => width = Some(c),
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
            self.symbol_located =
                e.attr_local("language").is_some() || e.attr_local("country").is_some();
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
            // The only property read is the colour of a section, which the code keeps.
            for (key, value) in &e.attrs {
                if key.starts_with("xmlns") {
                    continue;
                }
                match colour_for_hex(value).filter(|_| key == "fo:color" && self.colour.is_none()) {
                    Some(name) => self.colour = Some(name),
                    None => {
                        return Err(
                            "number format colour, font or other text formatting is not implemented"
                                .into(),
                        );
                    }
                }
            }
        } else if e.is(ns::ODF_STYLE, "map") {
            for (key, _) in &e.attrs {
                if !key.starts_with("xmlns")
                    && !matches!(key.as_str(), "style:condition" | "style:apply-style-name")
                {
                    return Err(format!(
                        "conditional style attribute '{key}' is not implemented"
                    ));
                }
            }
            let condition = e
                .attr_local("condition")
                .ok_or("a conditional style has no condition")?;
            let apply = e
                .attr_local("apply-style-name")
                .ok_or("a conditional style names no style")?;
            self.maps.push((condition.to_string(), apply.to_string()));
        } else {
            return Err(format!(
                "number format element '{}' is not implemented",
                e.local
            ));
        }
        Ok(())
    }

    /// LibreOffice writes a blank that sits beside literal text as one `number:text`
    /// whose one space is the blank: the first character (`_(` before text) or the last
    /// (`"-"_)`, written `- `). Only that shape, a single space at either end, is read;
    /// any other marked text is refused.
    fn finish_text(&mut self) {
        if let Some(text) = self.text.take() {
            match self.blank.take() {
                None => self.pieces.push(Piece::Literal(text)),
                Some(width) => match (text.strip_prefix(' '), text.strip_suffix(' ')) {
                    (Some(rest), _) if !rest.starts_with(' ') => {
                        self.pieces.push(Piece::Blank(width));
                        if !rest.is_empty() {
                            self.pieces.push(Piece::Literal(rest.to_string()));
                        }
                    }
                    (None, Some(rest)) if !rest.is_empty() && !rest.ends_with(' ') => {
                        self.pieces.push(Piece::Literal(rest.to_string()));
                        self.pieces.push(Piece::Blank(width));
                    }
                    _ => {
                        self.reason.get_or_insert_with(|| {
                            "a blank width must mark one space, at the start or the end".into()
                        });
                    }
                },
            }
        }
    }

    /// The canonical code and family of this style, or `None` for a boolean style,
    /// which changes nothing about the stored value.
    fn finish(mut self) -> Result<Option<Stored>, String> {
        if let Some(reason) = self.reason.take() {
            return Err(reason);
        }
        self.finish_text();
        if let Some(reason) = self.reason.take() {
            return Err(reason);
        }
        if self.elapsed {
            if self.kind != Kind::Time {
                return Err("elapsed hours are only read in a time style".into());
            }
            let mut hours = false;
            for piece in &mut self.pieces {
                if let Piece::Field(Field::Hours { long }) = *piece {
                    *piece = Piece::Field(Field::Elapsed { long });
                    hours = true;
                }
            }
            if !hours {
                return Err("elapsed time needs an hours field".into());
            }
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
        // A section of literal text alone is a format only inside a conditional style, so
        // it is checked where it is used. Any other style must be a format of its kind now.
        if !text_only(&pieces) {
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
        }
        if !self.maps.is_empty() && !matches!(self.kind, Kind::Number | Kind::Currency | Kind::Text)
        {
            return Err(
                "conditional formats other than numbers and text are not implemented".into(),
            );
        }
        Ok(Some(Stored {
            kind: self.kind,
            pieces,
            colour: self.colour,
            maps: self.maps,
            assumed: self.assumed,
        }))
    }
}

fn reject_attributes(e: &Element, name: &str) -> Result<(), String> {
    match e.attrs.iter().find(|(key, _)| !key.starts_with("xmlns")) {
        Some((key, _)) => Err(format!("{name} attribute '{key}' is not implemented")),
        None => Ok(()),
    }
}

/// A `number:number` element: the digits of a format.
///
/// A minimum of fewer decimal places than the places shown is the `?` form, and needs
/// `number:decimal-replacement=" "`: the places past the minimum that are zero show a
/// space. `loext:max-blank-integer-digits` is the integer `?` count, at most the integer
/// digits. Any other replacement, or a minimum above the places, is refused.
fn number_element(e: &Element) -> Result<Piece, String> {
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
                    | "grouping"
                    | "max-blank-integer-digits"
                    | "decimal-replacement"
            )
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
    let min_decimals = match e.attr_local("min-decimal-places") {
        Some(value) => value
            .parse::<u32>()
            .map_err(|_| "invalid minimum decimal places".to_string())?,
        None => decimals,
    };
    let blank_decimals = match e.attr_local("decimal-replacement") {
        None => false,
        Some(" ") => true,
        Some(_) => {
            return Err("a decimal replacement other than a space is not implemented".into());
        }
    };
    if min_decimals > decimals || (min_decimals < decimals && !blank_decimals) {
        return Err(
            "a minimum decimal count other than the decimal places is not implemented".into(),
        );
    }
    if blank_decimals && decimals == 0 {
        return Err("a decimal replacement needs decimal places".into());
    }
    let min_int = match e.attr_local("min-integer-digits") {
        Some(value) => value
            .parse::<u32>()
            .map_err(|_| "invalid integer digits".to_string())?,
        None => 1,
    };
    let blanks = match e.attr_local("max-blank-integer-digits") {
        Some(value) => value
            .parse::<u32>()
            .map_err(|_| "invalid blank integer digits".to_string())?,
        None => 0,
    };
    if blanks > min_int {
        return Err(
            "loext:max-blank-integer-digits above the integer digits is not implemented".into(),
        );
    }
    let grouping = match e.attr_local("grouping") {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err("invalid grouping".into()),
    };
    Ok(Piece::Number {
        min_int,
        blanks,
        grouping,
        decimals,
        min_decimals,
        blank_decimals,
    })
}

/// A `number:fraction` element. The whole part is shown when `min-integer-digits` is
/// given, and the fraction is improper when it is not. LibreOffice also writes
/// `min-integer-digits` on an improper fraction with a `0` numerator or a `?` integer
/// placeholder, so a numerator with `zeros-numerator-digits` or
/// `max-blank-integer-digits` is improper whatever its minimum. The denominator is a
/// variable one (`max-denominator-value` of 9 or 99, with the same
/// `min-denominator-digits`) or a fixed one (`denominator-value`).
fn fraction_element(e: &Element) -> Result<Piece, String> {
    for (key, _) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        if !matches!(
            key.rsplit(':').next(),
            Some(
                "min-integer-digits"
                    | "min-numerator-digits"
                    | "max-numerator-digits"
                    | "zeros-numerator-digits"
                    | "min-denominator-digits"
                    | "max-denominator-value"
                    | "denominator-value"
                    | "max-blank-integer-digits"
            )
        ) {
            return Err(format!("fraction attribute '{key}' is not implemented"));
        }
    }
    let number = |name: &str| -> Result<Option<u32>, String> {
        match e.attr_local(name) {
            Some(value) => value
                .parse::<u32>()
                .map(Some)
                .map_err(|_| format!("invalid fraction {name}")),
            None => Ok(None),
        }
    };
    let zeros = match e.attr_local("zeros-numerator-digits") {
        None => false,
        Some("1") => true,
        Some(_) => return Err("invalid fraction zeros-numerator-digits".into()),
    };
    let min_int = number("min-integer-digits")?;
    let blank_integer = number("max-blank-integer-digits")?;
    let whole = match (min_int, zeros, blank_integer) {
        (Some(digits), false, None) => Some(digits),
        _ => None,
    };
    let numerator = number("min-numerator-digits")?.unwrap_or(1);
    if let Some(max) = number("max-numerator-digits")?
        && max != numerator
    {
        return Err("a numerator with a different maximum digit count is not implemented".into());
    }
    let denominator = match (
        number("denominator-value")?,
        number("max-denominator-value")?,
    ) {
        (Some(value), None) => {
            if number("min-denominator-digits")?.is_some() {
                return Err("a fixed denominator with minimum digits is not implemented".into());
            }
            Denominator::Fixed(value)
        }
        (None, Some(max)) => {
            let digits = (1..=MAX_DENOMINATOR_DIGITS)
                .find(|digits| 10u32.pow(*digits) - 1 == max)
                .ok_or("a variable denominator must be 9 or 99 in its digit count")?;
            if number("min-denominator-digits")? != Some(digits) {
                return Err("a variable denominator needs its digits as the minimum".into());
            }
            Denominator::Digits(digits)
        }
        _ => return Err("a fraction needs one denominator, fixed or variable".into()),
    };
    Ok(Piece::Fraction {
        whole,
        numerator,
        zeros,
        denominator,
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
    let mut decimals = None;
    let mut min_decimals = None;
    for (key, value) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        match (key.rsplit(':').next(), value.as_str()) {
            (Some("style"), "long") => long = true,
            (Some("style"), "short") => {}
            (Some("textual"), "true") if name == "month" => textual = true,
            (Some("textual"), "false") if name == "month" => {}
            (Some("decimal-places"), value) if name == "seconds" => {
                decimals = Some(seconds_places(value)?);
            }
            (Some("min-decimal-places"), value) if name == "seconds" => {
                min_decimals = Some(seconds_places(value)?);
            }
            _ => return Err(format!("{name} attribute '{key}' is not implemented")),
        }
    }
    let decimals = decimals.unwrap_or(0);
    if min_decimals.unwrap_or(decimals) != decimals {
        return Err("fractional seconds need the same shown and minimum places".into());
    }
    Ok(match name {
        "day" => Field::Day { long },
        "day-of-week" => Field::Weekday { long },
        "month" => Field::Month { long, textual },
        "year" => Field::Year { long },
        "hours" => Field::Hours { long },
        "minutes" => Field::Minutes { long },
        _ => Field::Seconds { long, decimals },
    })
}

/// The decimal places of a seconds field, at most six.
fn seconds_places(value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|places| *places <= MAX_DECIMALS)
        .ok_or_else(|| "fractional seconds need 0 to 6 decimal places".to_string())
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
                | "loext:vertical-justify"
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
                | "css3t:text-justify"
                | "style:writing-mode"
        ) || name.starts_with("fo:margin")
    }
}

/// A cell style's format as [`Catalog::resolve_noted`] gives it: its code and family, and the
/// data style whose assumed currency symbol the caller notes.
pub type Resolved = (Option<(String, Family)>, Option<String>);

/// The number formats of one workbook.
///
/// A data style is held as its canonical code and family, as `Ok(None)` when it
/// changes nothing about the stored value (a boolean style), or as the reason it is
/// refused. The reason is reported where a cell uses the style.
#[derive(Default)]
pub struct Catalog {
    overflow: bool,
    formats: HashMap<String, Result<Option<Stored>, String>>,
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
                    if style.fill && local == "fill-character" {
                        style.fill = false;
                        let fill = style.text.take().unwrap_or_default();
                        let mut chars = fill.chars();
                        match (chars.next(), chars.next()) {
                            (Some(c), None) if c != '"' && c != '\\' && !c.is_control() => {
                                style.pieces.push(Piece::Fill(c));
                            }
                            _ => {
                                style.reason.get_or_insert_with(|| {
                                    "a repeat-fill names one character".into()
                                });
                            }
                        }
                    } else if style.text.is_some() && matches!(local, "text" | "currency-symbol") {
                        if local == "currency-symbol" && style.text.as_deref() == Some("") {
                            // An empty symbol is the currency of the style's locale. A
                            // locale the table lacks is refused; a file that names none reads
                            // as `$`, below.
                            match style.locale.as_ref() {
                                // No locale anywhere: LibreOffice shows the machine's default
                                // currency, which the file does not store. It is read as `$`
                                // and noted where a cell uses it.
                                None if !style.located && !style.symbol_located => {
                                    style.text = Some("$".into());
                                    style.assumed = true;
                                }
                                None => {
                                    style.reason.get_or_insert_with(|| {
                                        "a currency symbol with no text, the locale's currency, is not implemented".into()
                                    });
                                }
                                Some((language, country)) => {
                                    match locale_currency(language, country) {
                                        Some(symbol) => style.text = Some(symbol.into()),
                                        None => {
                                            style.reason.get_or_insert_with(|| {
                                            format!("the locale's currency for {language}-{country} is not implemented")
                                        });
                                        }
                                    }
                                }
                            }
                        }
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
        self.resolve_noted(name).map(|(format, _)| format)
    }

    /// The format of a cell style, as [`resolve`](Self::resolve), and the name of its data
    /// style when that style's currency symbol was assumed (see [`ASSUMED_SYMBOL_NOTE`]).
    /// The name is the data style the file names, so a caller notes each style once.
    pub fn resolve_noted(&self, name: &str) -> Result<Resolved, String> {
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
            None => Ok((None, None)),
            Some(data) => match self.formats.get(data) {
                Some(Ok(Some(style))) => {
                    let assumed = self.assumes(style).then(|| data.to_string());
                    Ok((self.assemble(style)?, assumed))
                }
                Some(Ok(None)) => Ok((None, None)),
                Some(Err(why)) => Err(why.clone()),
                None => Err(format!("number format '{data}' is not defined")),
            },
        }
    }

    /// Whether a data style shows an assumed currency symbol, in its own sections or in
    /// the conditional sections it applies.
    fn assumes(&self, style: &Stored) -> bool {
        style.assumed
            || style.maps.iter().any(|(_, apply)| {
                matches!(self.formats.get(apply), Some(Ok(Some(section))) if section.assumed)
            })
    }

    /// The canonical code and family of a stored style. A style with conditional maps
    /// is assembled from its sections, in the shape LibreOffice writes them.
    fn assemble(&self, style: &Stored) -> Result<Option<(String, Family)>, String> {
        if style.maps.is_empty() {
            let family = validate(&style.pieces)?;
            let section = Section {
                condition: None,
                colour: style.colour,
                pieces: style.pieces.clone(),
            };
            return Ok(Some((render_sections(&[section]), family)));
        }
        let mut conditions = Vec::new();
        let mut sections = Vec::new();
        for (condition, apply) in &style.maps {
            let section = match self.formats.get(apply) {
                Some(Ok(Some(section)))
                    if section.maps.is_empty()
                        && matches!(section.kind, Kind::Number | Kind::Currency) =>
                {
                    section
                }
                _ => {
                    return Err(format!(
                        "conditional style '{apply}' is not a plain number section"
                    ));
                }
            };
            conditions.push(odf_condition(condition)?);
            sections.push(Section {
                condition: None,
                colour: section.colour,
                pieces: section.pieces.clone(),
            });
        }
        let zero = |op: Op| Condition { op, bound: 0.0 };
        if style.kind == Kind::Text {
            if conditions != [zero(Op::Gt), zero(Op::Lt), zero(Op::Eq)] {
                return Err(
                    "a conditional text format must test above zero, below zero and zero, in that order"
                        .into(),
                );
            }
        } else if conditions != [zero(Op::Ge)] && conditions != [zero(Op::Gt), zero(Op::Lt)] {
            // The two shapes above are the implied signs of two or three sections, and
            // any other conditions are the sections' own.
            for (section, condition) in sections.iter_mut().zip(conditions) {
                section.condition = Some(condition);
            }
        }
        sections.push(Section {
            condition: None,
            colour: style.colour,
            pieces: style.pieces.clone(),
        });
        validate_sections(&sections)?;
        // Excel's accounting formats have four sections, the fourth showing text. A number
        // is shown by the first three, so the format is a number format when one of them
        // shows a number.
        let numeric = sections
            .iter()
            .any(|section| validate(&section.pieces) == Ok(Family::Number));
        let family = if sections.len() == 4 && !numeric {
            Family::Text
        } else {
            Family::Number
        };
        Ok(Some((render_sections(&sections), family)))
    }
}

/// A data style as read, before its conditional maps are assembled.
#[derive(Debug, Clone)]
struct Stored {
    kind: Kind,
    pieces: Vec<Piece>,
    colour: Option<&'static str>,
    /// `(condition, style name)` for each `style:map` child.
    maps: Vec<(String, String)>,
    /// The style's empty currency symbol was read as `$`.
    assumed: bool,
}

#[cfg(test)]
mod tests;

/// The built-in date and time codes: elapsed hours, fractional seconds and the 12-hour
/// clock, read, written back as the same code, and emitted as the data style LibreOffice
/// writes for them.
#[cfg(test)]
mod built_in_time_tests {
    use super::{Field, Piece, ods_style_xml, parse_code, render_code};

    #[test]
    fn elapsed_hours_and_fractional_seconds_read_and_write_back_as_their_code() {
        for code in [
            "[h]:mm:ss",
            "[hh]:mm",
            "mm:ss.0",
            "mm:ss.00",
            "h:mm AM/PM",
            "h:mm:ss AM/PM",
            "m/d/yyyy h:mm",
            "d-mmm-yy",
            "mmm-yy",
        ] {
            let pieces = parse_code(code).unwrap_or_else(|why| panic!("{code}: {why}"));
            assert_eq!(render_code(&pieces), code, "{code}");
        }
    }

    #[test]
    fn elapsed_hours_are_their_own_field_and_seconds_carry_their_places() {
        assert_eq!(
            parse_code("[h]:mm:ss").unwrap(),
            vec![
                Piece::Field(Field::Elapsed { long: false }),
                Piece::Literal(":".into()),
                Piece::Field(Field::Minutes { long: true }),
                Piece::Literal(":".into()),
                Piece::Field(Field::Seconds {
                    long: true,
                    decimals: 0,
                }),
            ]
        );
        assert_eq!(
            parse_code("mm:ss.0").unwrap().last(),
            Some(&Piece::Field(Field::Seconds {
                long: true,
                decimals: 1,
            }))
        );
    }

    #[test]
    fn a_format_with_a_bracketed_time_is_refused_only_where_it_is_not_elapsed_hours() {
        // Minutes or seconds in brackets, and elapsed hours beside a date, are not read.
        assert!(parse_code("[m]:ss").is_err());
        assert!(parse_code("[s]").is_err());
        let why = parse_code("[h]/d").unwrap_err();
        assert!(
            why.contains("elapsed hours cannot be shown with a date"),
            "{why}"
        );
    }

    #[test]
    fn elapsed_hours_write_a_time_style_that_does_not_wrap() {
        let pieces = parse_code("[h]:mm:ss").unwrap();
        let xml = ods_style_xml("N9", &pieces).unwrap();
        assert!(
            xml.starts_with(
                r#"<number:time-style style:name="N9" number:truncate-on-overflow="false">"#
            ),
            "{xml}"
        );
        assert!(xml.contains("<number:hours/>"), "{xml}");
        // A time without elapsed hours keeps the plain style.
        let plain = ods_style_xml("N1", &parse_code("h:mm:ss").unwrap()).unwrap();
        assert!(
            plain.starts_with(r#"<number:time-style style:name="N1">"#),
            "{plain}"
        );
    }

    #[test]
    fn fractional_seconds_write_their_decimal_places() {
        let xml = ods_style_xml("N2", &parse_code("mm:ss.0").unwrap()).unwrap();
        assert!(
            xml.contains(r#"<number:seconds number:style="long" number:decimal-places="1"/>"#),
            "{xml}"
        );
    }

    #[test]
    fn the_date_and_time_built_ins_write_their_date_or_time_style() {
        let date = ods_style_xml("N3", &parse_code("m/d/yyyy").unwrap()).unwrap();
        assert!(
            date.starts_with(r#"<number:date-style style:name="N3">"#),
            "{date}"
        );
        assert!(
            date.contains(
                r#"<number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year number:style="long"/>"#
            ),
            "{date}"
        );
        let meridiem = ods_style_xml("N4", &parse_code("h:mm AM/PM").unwrap()).unwrap();
        assert!(meridiem.starts_with("<number:time-style"), "{meridiem}");
        assert!(meridiem.contains("<number:am-pm/>"), "{meridiem}");
    }

    #[test]
    fn scientific_engineering_built_in_reads_as_it_did() {
        let pieces = parse_code("##0.0E+0").unwrap();
        assert_eq!(
            pieces,
            vec![Piece::Scientific {
                decimals: 1,
                exponent_digits: 1,
                forced_sign: true,
                engineering: true,
            }]
        );
    }
}
