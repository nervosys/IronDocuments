// SPDX-License-Identifier: AGPL-3.0-or-later
//! Formula syntax conversion between the engine's A1 form and OpenDocument's
//! `of:=` form, so a formula survives a trip through LibreOffice/OpenOffice.
//!
//! Engine:  `SUM(A1:B2)+Data!C3`, arguments separated by `,`
//! ODF:     `of:=SUM([.A1:.B2])+[$Data.C3]`, arguments separated by `;`
//!
//! Only what the engine itself can evaluate is converted. Anything else
//! (other formula namespaces, unterminated references) is refused with `None`
//! so a caller can report the loss instead of storing a mangled formula.

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$'
}

fn is_ref(word: &str) -> bool {
    let w = word.replace('$', "");
    let letters = w.chars().take_while(char::is_ascii_alphabetic).count();
    let digits = &w[letters..];
    (1..=3).contains(&letters)
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && crate::sheet::parse_a1(word).is_some()
}

fn needs_quotes(name: &str) -> bool {
    name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn quote(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

/// Engine A1 formula text (without a leading `=`) to the ODF form.
pub fn to_odf(formula: &str) -> String {
    let chars: Vec<char> = formula.trim_start_matches('=').chars().collect();
    let mut out = String::from("of:=");
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            out.push(c);
            i += 1;
            while i < chars.len() {
                out.push(chars[i]);
                i += 1;
                if chars[i - 1] == '"' {
                    break;
                }
            }
            continue;
        }
        if c == ',' {
            out.push(';');
            i += 1;
            continue;
        }
        if !(is_word(c) || c == '\'') {
            out.push(c);
            i += 1;
            continue;
        }
        let start = i;
        let mut qualifier: Option<String> = None;
        let mut j = i;
        if c == '\'' {
            let mut name = String::new();
            j += 1;
            while j < chars.len() {
                if chars[j] == '\'' {
                    if chars.get(j + 1) == Some(&'\'') {
                        name.push('\'');
                        j += 2;
                        continue;
                    }
                    break;
                }
                name.push(chars[j]);
                j += 1;
            }
            if chars.get(j) == Some(&'\'') && chars.get(j + 1) == Some(&'!') {
                qualifier = Some(name);
                j += 2;
            } else {
                let end = (j + 1).min(chars.len());
                out.extend(&chars[start..end]);
                i = end;
                continue;
            }
        } else {
            let mut k = j;
            while k < chars.len() && is_word(chars[k]) {
                k += 1;
            }
            if chars.get(k) == Some(&'!') {
                qualifier = Some(chars[j..k].iter().collect());
                j = k + 1;
            }
        }
        let mut k = j;
        while k < chars.len() && is_word(chars[k]) {
            k += 1;
        }
        let word: String = chars[j..k].iter().collect();
        let preceded = start > 0 && is_word(chars[start - 1]);
        if !is_ref(&word) || chars.get(k) == Some(&'(') || preceded {
            let end = k.max(start + 1);
            out.extend(&chars[start..end]);
            i = end;
            continue;
        }
        let mut second = None;
        let mut end = k;
        if chars.get(k) == Some(&':') {
            let mut m = k + 1;
            while m < chars.len() && is_word(chars[m]) {
                m += 1;
            }
            let w: String = chars[k + 1..m].iter().collect();
            if is_ref(&w) {
                second = Some(w);
                end = m;
            }
        }
        out.push('[');
        if let Some(q) = &qualifier {
            out.push('$');
            if needs_quotes(q) {
                out.push_str(&quote(q));
            } else {
                out.push_str(q);
            }
        }
        out.push('.');
        out.push_str(&word);
        if let Some(w) = second {
            out.push_str(":.");
            out.push_str(&w);
        }
        out.push(']');
        i = end;
    }
    out
}

/// ODF formula text to the engine's A1 form (no leading `=`).
///
/// Returns `None` for formulas in another namespace or with malformed
/// references.
pub fn from_odf(formula: &str) -> Option<String> {
    let body = formula
        .strip_prefix("of:=")
        .or_else(|| formula.strip_prefix('='))?;
    // A doubled prefix is what LibreOffice writes for a formula it could not read.
    // It is not a formula, and passing it on would store text the engine rejects.
    if body.starts_with("of:=") || body.starts_with('=') {
        return None;
    }
    let chars: Vec<char> = body.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' => {
                out.push(c);
                i += 1;
                while i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                    if chars[i - 1] == '"' {
                        break;
                    }
                }
            }
            ';' => {
                out.push(',');
                i += 1;
            }
            '[' => {
                let mut j = i + 1;
                let mut quoted = false;
                while j < chars.len() && (quoted || chars[j] != ']') {
                    if chars[j] == '\'' {
                        quoted = !quoted;
                    }
                    j += 1;
                }
                if j >= chars.len() {
                    return None;
                }
                let inner: String = chars[i + 1..j].iter().collect();
                out.push_str(&reference(&inner)?);
                i = j + 1;
            }
            _ if is_excel_namespace(&chars, i) => {
                // LibreOffice writes the functions Excel added after 2007 in this
                // namespace. The name after it is the function, as in the engine.
                i += EXCEL_NAMESPACE.chars().count();
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    Some(out)
}

/// The namespace LibreOffice writes beside Excel 2010 and later functions, such as
/// `COM.MICROSOFT.MAXIFS`.
const EXCEL_NAMESPACE: &str = "COM.MICROSOFT.";

/// Whether the namespace starts at `i`, on a name boundary.
fn is_excel_namespace(chars: &[char], i: usize) -> bool {
    let n = EXCEL_NAMESPACE.chars().count();
    let at_boundary =
        i == 0 || !(chars[i - 1].is_ascii_alphanumeric() || matches!(chars[i - 1], '.' | '_'));
    at_boundary
        && i + n <= chars.len()
        && chars[i..i + n]
            .iter()
            .zip(EXCEL_NAMESPACE.chars())
            .all(|(a, b)| a.eq_ignore_ascii_case(&b))
}

/// Convert the inside of `[...]`: `.A1`, `$Sheet.A1:.B2`, `$'My Sheet'.A1`.
fn reference(inner: &str) -> Option<String> {
    let chars: Vec<char> = inner.chars().collect();
    let mut parts: Vec<(Option<String>, String)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut sheet = None;
        // A sheet name is written `$Sheet.` by this engine's own export, and as `Sheet.`
        // by LibreOffice, which leaves off the `$` on a range's first part.
        let named = chars[i] == '$' && chars.get(i + 1).is_some_and(|c| *c != '.');
        let bare = chars[i] != '$' && chars[i] != '.';
        if named || bare {
            // A sheet name, possibly quoted, ending at the next '.'.
            if named {
                i += 1;
            }
            let mut name = String::new();
            if chars.get(i) == Some(&'\'') {
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if chars.get(i + 1) == Some(&'\'') {
                            name.push('\'');
                            i += 2;
                            continue;
                        }
                        i += 1;
                        break;
                    }
                    name.push(chars[i]);
                    i += 1;
                }
            } else {
                while i < chars.len() && chars[i] != '.' {
                    name.push(chars[i]);
                    i += 1;
                }
            }
            sheet = Some(name);
        }
        if chars.get(i) != Some(&'.') {
            return None;
        }
        i += 1;
        let start = i;
        while i < chars.len() && chars[i] != ':' {
            i += 1;
        }
        let cell: String = chars[start..i].iter().collect();
        if !is_ref(&cell) {
            return None;
        }
        parts.push((sheet, cell));
        if chars.get(i) == Some(&':') {
            i += 1;
        }
    }
    let qualify = |sheet: &Option<String>| match sheet {
        Some(s) if needs_quotes(s) => format!("{}!", quote(s)),
        Some(s) => format!("{s}!"),
        None => String::new(),
    };
    match parts.as_slice() {
        [(s, a)] => Some(format!("{}{a}", qualify(s))),
        // A range written `[$S.A1:.B2]`; the second part inherits the sheet.
        [(s, a), (_, b)] => Some(format!("{}{a}:{b}", qualify(s))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_to_odf() {
        assert_eq!(to_odf("SUM(A1:B2)+C3"), "of:=SUM([.A1:.B2])+[.C3]");
        assert_eq!(to_odf("Data!A2*2"), "of:=[$Data.A2]*2");
        assert_eq!(to_odf("'My Sheet'!$A$1"), "of:=[$'My Sheet'.$A$1]");
        assert_eq!(
            to_odf("IF(A1>0,\"a,b\",LOG10(A1))"),
            "of:=IF([.A1]>0;\"a,b\";LOG10([.A1]))"
        );
        assert_eq!(to_odf("Sheet2!A1:B2"), "of:=[$Sheet2.A1:.B2]");
    }

    #[test]
    fn odf_to_engine() {
        assert_eq!(
            from_odf("of:=SUM([.A1:.B2])+[.C3]").unwrap(),
            "SUM(A1:B2)+C3"
        );
        assert_eq!(from_odf("of:=[$Data.A2]*2").unwrap(), "Data!A2*2");
        assert_eq!(
            from_odf("of:=[$'My Sheet'.$A$1]").unwrap(),
            "'My Sheet'!$A$1"
        );
        assert_eq!(
            from_odf("of:=IF([.A1]>0;\"a;b\";1)").unwrap(),
            "IF(A1>0,\"a;b\",1)"
        );
        assert_eq!(from_odf("of:=[$Sheet2.A1:.B2]").unwrap(), "Sheet2!A1:B2");
        // LibreOffice's form, with no `$` on the sheet name of a range.
        assert_eq!(
            from_odf("of:=SUM([Sales.$G$3:.$G$14])").unwrap(),
            "SUM(Sales!$G$3:$G$14)"
        );
        // An Excel 2010 function written in LibreOffice's namespace is the function itself.
        assert_eq!(
            from_odf("of:=COM.MICROSOFT.MAXIFS([.A1:.A3];[.B1:.B3];\">1\")").unwrap(),
            "MAXIFS(A1:A3,B1:B3,\">1\")"
        );
    }

    #[test]
    fn round_trips() {
        for f in [
            "SUM(A1:A5)",
            "Data!A2*2",
            "'It''s'!B7+1",
            "IF(AND(A1>1,B1<2),\"x\",\"y\")",
            "MAX(Data!A1:A3,Other!B2)",
        ] {
            assert_eq!(from_odf(&to_odf(f)).unwrap(), f, "{f}");
        }
    }

    #[test]
    fn empty_arguments_survive_the_round_trip() {
        // An empty argument is a `;` with nothing between, which is how
        // LibreOffice writes it, and it comes back as the same `,`.
        assert_eq!(to_odf("IF(A1,,2)"), "of:=IF([.A1];;2)");
        assert_eq!(
            to_odf("VLOOKUP(A1,B1:C5,2,)"),
            "of:=VLOOKUP([.A1];[.B1:.C5];2;)"
        );
        assert_eq!(from_odf("of:=IF([.A1];;2)").unwrap(), "IF(A1,,2)");
        assert_eq!(
            from_odf("of:=VLOOKUP([.A1];[.B1:.C5];2;)").unwrap(),
            "VLOOKUP(A1,B1:C5,2,)"
        );
        for f in [
            "IF(A1,,2)",
            "VLOOKUP(A1,B1:C5,2,)",
            "SUM(,1,)",
            "F(,)",
            "F()",
        ] {
            assert_eq!(from_odf(&to_odf(f)).unwrap(), f, "{f}");
        }
    }

    #[test]
    fn foreign_or_broken_formulas_are_refused() {
        assert!(from_odf("oooc:=1+1").is_none());
        assert!(from_odf("of:=[.A1").is_none());
        assert!(from_odf("of:=[.notacell]").is_none());
    }
}
