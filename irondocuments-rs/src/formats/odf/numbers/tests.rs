// SPDX-License-Identifier: AGPL-3.0-or-later
use super::*;

/// Wraps data styles in a styles part, with the namespaces the reader is given.
fn catalog(body: &str) -> Catalog {
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><office:document-styles xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\" xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" xmlns:loext=\"urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0\"><office:styles>{body}</office:styles></office:document-styles>"
    );
    let mut catalog = Catalog::default();
    catalog.read(xml.as_bytes());
    catalog
}

/// The format a cell gets from a data style named `N`, through a plain cell style `C`.
fn format_of(data_style: &str) -> Result<Option<(String, Family)>, String> {
    let body = format!(
        "{data_style}<style:style style:name=\"C\" style:family=\"table-cell\" style:data-style-name=\"N\"/>"
    );
    catalog(&body).resolve("C")
}

fn code_of(data_style: &str) -> String {
    format_of(data_style).unwrap().unwrap().0
}

const TWO_DECIMALS: &str = "<number:number number:decimal-places=\"2\" number:min-decimal-places=\"2\" number:min-integer-digits=\"1\"";

#[test]
fn canonical_codes_parse_and_render_to_themselves() {
    for code in [
        "0",
        "0.00",
        "0.000000",
        "00",
        "000.0",
        "#,##0",
        "#,##0.00",
        "0%",
        "0.00%",
        "#,##0%",
        "\"€\"#,##0.00",
        "#,##0.00\" kg\"",
        "yyyy-mm-dd",
        "dd/mm/yyyy",
        "d mmm yyyy",
        "dddd\", \"mmmm d\", \"yyyy",
        "ddd d mmmm yy",
        "hh:mm:ss",
        "h:mm AM/PM",
        "mm:ss",
        "yyyy-mm-dd hh:mm",
        "ss",
        "#",
        "#.00",
        "#.0000",
        "@",
        "\"Total: \"@",
        "0.00E+00",
        "0.0E+0",
        "0E-00",
        "##0.0E+0",
        "##0.000E+000",
        "#,##0_)",
        "$#,##0_)",
        "0.00_-",
        "_)0",
        "0.00_)\"kg\"",
        "# ?/?",
        "# ??/??",
        "?/?",
        "??/??",
        "0 ?/?",
        "# ?/8",
        "# ?/16",
        "# ??/8",
        "0/100",
        "0/8",
        "?/10",
        "??/8",
        "??0",
        "??0.00",
        "???.??",
        "?0",
        "0.0??",
        "0.??",
        "?0.0?",
        "0.00?",
        "*-#,##0",
        "#,##0* ",
        "0*x",
        "_(* #,##0_)",
        "_(* -??_)",
    ] {
        let pieces = parse_code(code).unwrap_or_else(|why| panic!("{code}: {why}"));
        assert_eq!(render_code(&pieces), code, "{code}");
        assert_eq!(parse_code(&render_code(&pieces)).unwrap(), pieces, "{code}");
    }
}

#[test]
fn excel_spellings_read_to_their_canonical_code() {
    // Currency symbols in brackets and backslash escapes become plain text.
    assert_eq!(
        render_code(&parse_code("[$€-407]#,##0.00").unwrap()),
        "\"€\"#,##0.00"
    );
    assert_eq!(render_code(&parse_code("[$$-409]0").unwrap()), "$0");
    assert_eq!(render_code(&parse_code("\\-0.00").unwrap()), "-0.00");
    // Excel reads an `m` beside an hour as minutes, and this module does too.
    assert_eq!(render_code(&parse_code("h:m").unwrap()), "h:m");
    assert_eq!(render_code(&parse_code("hh:mm:ss").unwrap()), "hh:mm:ss");
    // Empty quoted text disappears.
    assert_eq!(render_code(&parse_code("\"\"0.00").unwrap()), "0.00");
}

#[test]
fn formats_that_cannot_be_expressed_are_refused_with_a_reason() {
    for (code, reason) in [
        ("[Red]0.00", "bracketed"),
        ("[>100]0", "bracketed"),
        ("0.00;-0.00", "';'"),
        ("0.#", "optional decimal places"),
        ("#.##", "not implemented"),
        ("0.0000000", "more than 6 decimal places"),
        ("0.0E+00%", "percent sign with scientific"),
        ("0.0E+", "exponent digits"),
        ("#E+00", "with scientific notation is not implemented"),
        ("0.0E+0000", "more than 3 exponent digits"),
        ("0.0E+00 0", "more than one number"),
        ("@0", "text placeholder cannot"),
        ("@ dd", "text placeholder cannot"),
        ("General", "'g'"),
        ("_", "needs a character after it"),
        ("0*", "needs a character after it"),
        ("0?", "digit placeholders"),
        ("0.?0", "digit placeholders"),
        ("?0?", "digit placeholders"),
        ("0/", "needs a denominator"),
        ("#,##0/8", "numerator"),
        ("0/0", "denominator"),
        ("0/1000", "above 999"),
        ("0/???", "denominator"),
        ("?/???", "1 or 2 denominator digits"),
        ("#?/?", "numerator"),
        ("# ?/?0", "denominator"),
        ("0.00 ?/?.0", "more than one number"),
        ("0_\"", "quotes and backslashes"),
        ("ddddd", "'ddddd'"),
        ("yyy", "'yyy'"),
        ("0 0", "more than one number"),
        ("00:00.00", "more than one number"),
        ("0.00%%", "more than one percent"),
        ("%", "percent sign needs a number"),
        ("[$€-407]", "no number"),
        ("ss.0000000", "more than 6 decimal places"),
        ("hh mmm", "ambiguous"),
        ("a", "only supported as AM/PM"),
        ("\"unclosed", "not closed"),
        ("0\\", "backslash"),
    ] {
        let why = parse_code(code).expect_err(code);
        assert!(why.contains(reason), "{code}: {why}");
    }
}

#[test]
fn number_styles_map_to_their_codes() {
    assert_eq!(
        code_of(&format!(
            "<number:number-style style:name=\"N\">{TWO_DECIMALS} number:grouping=\"true\"/></number:number-style>"
        )),
        "#,##0.00"
    );
    assert_eq!(
        code_of(
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" number:min-integer-digits=\"1\" number:grouping=\"false\"/></number:number-style>"
        ),
        "0"
    );
    assert_eq!(
        code_of(
            "<number:number-style style:name=\"N\"><number:number number:min-integer-digits=\"3\"/></number:number-style>"
        ),
        "000"
    );
    // A text element is literal text, which the canonical code quotes where needed.
    assert_eq!(
        code_of(&format!(
            "<number:number-style style:name=\"N\"><number:text>+</number:text>{TWO_DECIMALS}/><number:text> km</number:text></number:number-style>"
        )),
        "+0.00\" km\""
    );
}

#[test]
fn currency_styles_map_their_symbol_as_text() {
    assert_eq!(
        code_of(&format!(
            "<number:currency-style style:name=\"N\"><number:currency-symbol>$</number:currency-symbol>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
        )),
        "$#,##0.00"
    );
    assert_eq!(
        code_of(&format!(
            "<number:currency-style style:name=\"N\">{TWO_DECIMALS} number:grouping=\"true\"/><number:text> </number:text><number:currency-symbol number:language=\"de\" number:country=\"DE\">€</number:currency-symbol></number:currency-style>"
        )),
        "#,##0.00\" €\""
    );
}

#[test]
fn an_empty_currency_symbol_takes_the_symbol_of_its_style_locale() {
    // LibreOffice writes the locale on the style and an empty symbol; the symbol is the
    // locale's currency. The locale's case does not matter.
    let styled = |language: &str, country: &str| {
        format!(
            "<number:currency-style style:name=\"N\" number:language=\"{language}\" number:country=\"{country}\"><number:currency-symbol/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
        )
    };
    assert_eq!(code_of(&styled("en", "US")), "$#,##0.00");
    assert_eq!(code_of(&styled("en", "GB")), "\"£\"#,##0.00");
    assert_eq!(code_of(&styled("EN", "gb")), "\"£\"#,##0.00");
    assert_eq!(code_of(&styled("ja", "JP")), "\"¥\"#,##0.00");
    assert_eq!(code_of(&styled("de", "CH")), "\"CHF\"#,##0.00");
}

#[test]
fn an_empty_currency_symbol_is_refused_by_name_when_its_locale_is_not_in_the_table() {
    let why = format_of(&format!(
        "<number:currency-style style:name=\"N\" number:language=\"xx\" number:country=\"YY\"><number:currency-symbol/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .expect_err("an unlisted locale is refused");
    assert!(why.contains("the locale's currency for xx-YY"), "{why}");
    // A locale with no country names no currency either.
    let why = format_of(&format!(
        "<number:currency-style style:name=\"N\" number:language=\"en\"><number:currency-symbol/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .expect_err("a language alone is refused");
    assert!(why.contains("the locale's currency"), "{why}");
}

/// The data style `N` read as a cell's format, with its assumed-symbol note.
fn noted_of(styles: &str) -> Result<Resolved, String> {
    let body = format!(
        "{styles}<style:style style:name=\"C\" style:family=\"table-cell\" style:data-style-name=\"N\"/>"
    );
    catalog(&body).resolve_noted("C")
}

#[test]
fn an_empty_currency_symbol_with_no_locale_is_read_as_dollar_and_noted() {
    let (format, assumed) = noted_of(&format!(
        "<number:currency-style style:name=\"N\"><number:currency-symbol/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .unwrap();
    assert_eq!(format.unwrap().0, "$#,##0.00");
    assert_eq!(assumed.as_deref(), Some("N"));
    assert_eq!(
        ASSUMED_SYMBOL_NOTE,
        "currency symbol not stored in the file; assumed $"
    );
}

#[test]
fn a_symbol_the_file_stores_or_a_locale_maps_is_not_noted() {
    // An explicit symbol is the file's own; an empty one with a locale is the locale's.
    let explicit = noted_of(&format!(
        "<number:currency-style style:name=\"N\"><number:currency-symbol>$</number:currency-symbol>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .unwrap();
    assert_eq!(explicit.1, None);
    let located = noted_of(&format!(
        "<number:currency-style style:name=\"N\" number:language=\"en\" number:country=\"US\"><number:currency-symbol/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .unwrap();
    assert_eq!(located.0.unwrap().0, "$#,##0.00");
    assert_eq!(located.1, None);
}

#[test]
fn an_empty_currency_symbol_with_a_partial_or_symbol_locale_is_still_refused() {
    // A locale on the symbol element is one this reader does not map, so it is not `$`.
    let why = noted_of(&format!(
        "<number:currency-style style:name=\"N\"><number:currency-symbol number:language=\"de\" number:country=\"DE\"/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .expect_err("a symbol locale with no style locale is refused");
    assert!(why.contains("the locale's currency"), "{why}");
    // A language with no country is a partial locale, refused rather than assumed.
    let why = noted_of(&format!(
        "<number:currency-style style:name=\"N\" number:language=\"en\"><number:currency-symbol/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .expect_err("a language alone is refused");
    assert!(why.contains("the locale's currency"), "{why}");
}

#[test]
fn an_assumed_symbol_in_a_conditional_section_is_noted_on_the_data_style_that_applies_it() {
    // The sections of a conditional style are styles of their own, as LibreOffice writes
    // Excel's accounting formats. The note belongs to the style a cell names.
    let (format, assumed) = noted_of(&format!(
        "<number:currency-style style:name=\"N\"><number:currency-symbol>€</number:currency-symbol>{TWO_DECIMALS} number:grouping=\"true\"/><style:map style:condition=\"value()&gt;=0\" style:apply-style-name=\"NP0\"/></number:currency-style><number:currency-style style:name=\"NP0\" style:volatile=\"true\"><number:currency-symbol/>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    ))
    .unwrap();
    let code = format.unwrap().0;
    assert!(code.contains('$') && code.contains('€'), "{code}");
    assert_eq!(assumed.as_deref(), Some("N"));
}

#[test]
fn an_accounting_style_with_a_text_section_is_a_number_format() {
    // LibreOffice writes Excel's accounting formats (ids 42 and 44) as a text style: three
    // number sections, chosen by the value's sign, and a fourth section that shows text. A
    // number is shown by the first three, so a currency cell may use it.
    let accounting = format!(
        "<number:text-style style:name=\"N\"><number:text-content/><style:map style:condition=\"value()&gt;0\" style:apply-style-name=\"P0\"/><style:map style:condition=\"value()&lt;0\" style:apply-style-name=\"P1\"/><style:map style:condition=\"value()=0\" style:apply-style-name=\"P2\"/></number:text-style><number:currency-style style:name=\"P0\" style:volatile=\"true\"><number:currency-symbol>$</number:currency-symbol>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style><number:currency-style style:name=\"P1\" style:volatile=\"true\"><number:currency-symbol>$</number:currency-symbol>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style><number:currency-style style:name=\"P2\" style:volatile=\"true\"><number:currency-symbol>$</number:currency-symbol>{TWO_DECIMALS} number:grouping=\"true\"/></number:currency-style>"
    );
    let (code, family) = format_of(&accounting).unwrap().unwrap();
    assert_eq!(family, Family::Number, "{code}");
    assert!(code.contains('$') && code.contains(";"), "{code}");
}

#[test]
fn percentage_styles_map_their_sign_and_multiply() {
    let (code, family) = format_of(&format!(
        "<number:percentage-style style:name=\"N\">{TWO_DECIMALS}/><number:text>%</number:text></number:percentage-style>"
    ))
    .unwrap()
    .unwrap();
    assert_eq!((code.as_str(), family), ("0.00%", Family::Percent));
    // A percent sign inside a number style is text, which does not multiply.
    assert_eq!(
        code_of(&format!(
            "<number:number-style style:name=\"N\">{TWO_DECIMALS}/><number:text>%</number:text></number:number-style>"
        )),
        "0.00\"%\""
    );
    // A percentage style with no sign would multiply without showing it.
    let why = format_of(&format!(
        "<number:percentage-style style:name=\"N\">{TWO_DECIMALS}/></number:percentage-style>"
    ))
    .unwrap_err();
    assert!(why.contains("percent sign"), "{why}");
}

#[test]
fn date_and_time_styles_map_their_fields() {
    let (code, family) = format_of(
        "<number:date-style style:name=\"N\"><number:year number:style=\"long\"/><number:text>-</number:text><number:month number:style=\"long\"/><number:text>-</number:text><number:day number:style=\"long\"/></number:date-style>",
    )
    .unwrap()
    .unwrap();
    assert_eq!((code.as_str(), family), ("yyyy-mm-dd", Family::Date));
    assert_eq!(
        code_of(
            "<number:date-style style:name=\"N\"><number:day/><number:text> </number:text><number:month number:textual=\"true\"/><number:text> </number:text><number:year/></number:date-style>"
        ),
        "d mmm yy"
    );
    assert_eq!(
        code_of(
            "<number:date-style style:name=\"N\"><number:day-of-week number:style=\"long\"/><number:text>, </number:text><number:month number:textual=\"true\" number:style=\"long\"/><number:text> </number:text><number:day/></number:date-style>"
        ),
        "dddd\", \"mmmm d"
    );
    let (code, family) = format_of(
        "<number:time-style style:name=\"N\"><number:hours number:style=\"long\"/><number:text>:</number:text><number:minutes number:style=\"long\"/><number:text>:</number:text><number:seconds number:style=\"long\"/></number:time-style>",
    )
    .unwrap()
    .unwrap();
    assert_eq!((code.as_str(), family), ("hh:mm:ss", Family::Time));
    assert_eq!(
        code_of(
            "<number:time-style style:name=\"N\"><number:hours/><number:text>:</number:text><number:minutes number:style=\"long\"/><number:text> </number:text><number:am-pm/></number:time-style>"
        ),
        "h:mm AM/PM"
    );
}

#[test]
fn boolean_styles_change_nothing_and_text_formats_are_refused() {
    assert_eq!(
        format_of(
            "<number:boolean-style style:name=\"N\"><number:boolean/></number:boolean-style>"
        ),
        Ok(None)
    );
    // A text style with a placeholder is the `@` format; one without has no number,
    // percent, date or text part to show, and is refused.
    assert_eq!(
        format_of("<number:text-style style:name=\"N\"><number:text-content/></number:text-style>"),
        Ok(Some(("@".into(), Family::Text)))
    );
    let why = format_of(
        "<number:text-style style:name=\"N\"><number:text>x</number:text></number:text-style>",
    )
    .unwrap_err();
    assert!(why.contains("no number, percent or date part"), "{why}");
}

#[test]
fn ods_data_styles_that_cannot_be_expressed_are_refused_with_a_reason() {
    for (style, reason) in [
        (
            "<number:number-style style:name=\"N\"><number:scientific-number number:decimal-places=\"1\" number:min-integer-digits=\"2\"/></number:number-style>",
            "integer digit",
        ),
        (
            "<number:number-style style:name=\"N\"><number:fraction number:min-integer-digits=\"1\"/></number:number-style>",
            "fraction",
        ),
        (
            "<number:number-style style:name=\"N\"><style:map style:condition=\"value()&gt;0\" style:apply-style-name=\"P1\"/><number:number number:decimal-places=\"0\"/></number:number-style>",
            "conditional",
        ),
        (
            "<number:number-style style:name=\"N\"><style:text-properties fo:font-size=\"12pt\"/><number:number number:decimal-places=\"0\"/></number:number-style>",
            "colour",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" loext:max-blank-integer-digits=\"2\"/></number:number-style>",
            "loext:max-blank-integer-digits",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" number:display-factor=\"1000\"/></number:number-style>",
            "display-factor",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" number:min-decimal-places=\"2\"/></number:number-style>",
            "minimum decimal",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" number:min-integer-digits=\"17\"/></number:number-style>",
            "more than 16 integer digits",
        ),
        (
            "<number:date-style style:name=\"N\" number:calendar=\"hijri\"><number:year/></number:date-style>",
            "calendars",
        ),
        (
            "<number:time-style style:name=\"N\"><number:seconds number:style=\"long\" number:decimal-places=\"1\" number:min-decimal-places=\"2\"/></number:time-style>",
            "same shown and minimum places",
        ),
        (
            "<number:date-style style:name=\"N\"><number:era/></number:date-style>",
            "era",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\"/><number:day/></number:number-style>",
            "date or time field",
        ),
    ] {
        let why = format_of(style).expect_err(style);
        assert!(why.contains(reason), "{reason}: {why}");
    }
}

#[test]
fn cell_styles_with_formatting_or_missing_styles_are_refused_where_used() {
    // A cell style with a property the reader does not list cannot be ignored, and
    // presentation formatting beside it is no reason to refuse on its own.
    let unlisted = format!(
        "<number:number-style style:name=\"N\">{TWO_DECIMALS}/></number:number-style><style:style style:name=\"C\" style:family=\"table-cell\" style:data-style-name=\"N\"><style:table-cell-properties style:vertical-align=\"bottom\" style:writing-mode=\"tb-rl\"/></style:style>"
    );
    let why = catalog(&unlisted).resolve("C").unwrap_err();
    assert!(why.contains("carries 'style:writing-mode'"), "{why}");
    let presentation = format!(
        "<number:number-style style:name=\"N\">{TWO_DECIMALS}/></number:number-style><style:style style:name=\"C\" style:family=\"table-cell\" style:data-style-name=\"N\"><style:table-cell-properties style:vertical-align=\"bottom\"/></style:style>"
    );
    assert!(catalog(&presentation).resolve("C").is_ok());
    let missing = catalog(
        "<style:style style:name=\"C\" style:family=\"table-cell\" style:data-style-name=\"GONE\"/>",
    );
    assert!(
        missing
            .resolve("C")
            .unwrap_err()
            .contains("'GONE' is not defined")
    );
    assert!(
        missing
            .resolve("UNKNOWN")
            .unwrap_err()
            .contains("not defined")
    );
}

#[test]
fn a_plain_cell_style_inherits_its_parents_number_format() {
    let body = format!(
        "<number:number-style style:name=\"N\">{TWO_DECIMALS}/></number:number-style><style:style style:name=\"P\" style:family=\"table-cell\" style:data-style-name=\"N\"/><style:style style:name=\"C\" style:family=\"table-cell\" style:parent-style-name=\"P\"/>"
    );
    let (code, family) = catalog(&body).resolve("C").unwrap().unwrap();
    assert_eq!((code.as_str(), family), ("0.00", Family::Number));
}

#[test]
fn text_placeholders_read_from_text_styles() {
    let text = "<number:text-style style:name=\"N\"><number:text-content/></number:text-style>";
    assert_eq!(format_of(text).unwrap(), Some(("@".into(), Family::Text)));
    let quoted = "<number:text-style style:name=\"N\"><number:text>Total: </number:text><number:text-content/></number:text-style>";
    assert_eq!(code_of(quoted), "\"Total: \"@");
    // A text style with no placeholder would show nothing of the cell's text.
    let bare =
        "<number:text-style style:name=\"N\"><number:text>x</number:text></number:text-style>";
    assert!(format_of(bare).is_err());
    // A placeholder outside a text style has no meaning there.
    let misplaced =
        "<number:number-style style:name=\"N\"><number:text-content/></number:number-style>";
    assert!(
        format_of(misplaced)
            .unwrap_err()
            .contains("text placeholder")
    );
}

#[test]
fn scientific_notation_reads_from_number_styles() {
    let scientific = |attributes: &str| {
        format!(
            "<number:number-style style:name=\"N\"><number:scientific-number {attributes}/></number:number-style>"
        )
    };
    assert_eq!(
        code_of(&scientific(
            "number:decimal-places=\"2\" loext:min-decimal-places=\"2\" number:min-integer-digits=\"1\" number:min-exponent-digits=\"2\" loext:exponent-interval=\"1\" loext:forced-exponent-sign=\"true\""
        )),
        "0.00E+00"
    );
    assert_eq!(
        code_of(&scientific(
            "number:decimal-places=\"1\" loext:min-decimal-places=\"1\" number:min-integer-digits=\"1\" number:min-exponent-digits=\"1\" loext:exponent-interval=\"3\" loext:forced-exponent-sign=\"false\""
        )),
        "##0.0E-0"
    );
    // A decimal count that is not the minimum, a second integer digit, an odd
    // interval and an unknown attribute are each refused by name.
    for (attributes, reason) in [
        (
            "number:decimal-places=\"2\" loext:min-decimal-places=\"1\"",
            "minimum decimal count",
        ),
        (
            "number:decimal-places=\"2\" number:min-integer-digits=\"2\"",
            "integer digit",
        ),
        (
            "number:decimal-places=\"2\" loext:exponent-interval=\"2\"",
            "exponent interval",
        ),
        (
            "number:decimal-places=\"2\" number:grouping=\"true\"",
            "scientific attribute 'number:grouping'",
        ),
    ] {
        let why = format_of(&scientific(attributes)).expect_err(attributes);
        assert!(why.contains(reason), "{attributes}: {why}");
    }
    // Scientific notation is a number, not a percentage or a date.
    let percentage = "<number:percentage-style style:name=\"N\"><number:scientific-number number:decimal-places=\"2\"/><number:text>%</number:text></number:percentage-style>";
    assert!(format_of(percentage).is_err());
}

#[test]
fn sections_and_colours_read_as_one_code_and_round_trip() {
    for code in [
        "[Red]0.00",
        "[Blue]#,##0;[Red]-#,##0",
        "\"$\"#,##0_);\\(\"$\"#,##0\\)",
        "0;[Red]-0",
        "[>100]\"big \"0;0.00",
        "[<0]\"neg \"0;[>100]\"big \"0;0",
        "#,##0.00;(#,##0.00);\"-\"",
        "0;-0;0;\"T:\"@",
        "[Cyan]0;[Magenta]-0;[Yellow]0;[White]@",
    ] {
        let sections = parse_sections(code).unwrap_or_else(|why| panic!("{code}: {why}"));
        let canonical = render_sections(&sections);
        assert_eq!(parse_sections(&canonical).unwrap(), sections, "{code}");
    }
}

#[test]
fn section_shapes_that_cannot_be_expressed_are_refused_with_a_reason() {
    for (code, reason) in [
        ("0;0;0;0;0", "at most four"),
        ("[>100]0", "single conditional"),
        ("[>100]0;[<0]0;[>5]0;0", "four sections"),
        ("[>100]0;0;0", "three sections"),
        ("0;[>5]0", "only the first"),
        ("[>100]0;[<0]0;0;\"T\"@", "conditions with four"),
        ("0;0;0;0", "text placeholder"),
        ("0;;0", "empty format section"),
        ("[Red][Blue]0", "two colours"),
        ("[<>5]0;0", "not-equal"),
        ("[h]:mm;0", "not implemented"),
        ("0;0;0;@0", "cannot also show"),
        ("0%;0", "percent and scientific sections"),
        ("[>100]0;0;\"x\"", "three sections"),
        ("0;0.0\"", "not closed"),
    ] {
        let why = parse_sections(code).expect_err(code);
        assert!(why.contains(reason), "{code}: {why}");
    }
}

#[test]
fn the_section_that_holds_a_value_and_its_sign_follow_libreoffice() {
    let shown = |code: &str, value: f64| {
        let sections = parse_sections(code).unwrap();
        let (index, sign) = select(&sections, value);
        (index, sign)
    };
    // Two sections: the first takes zero and positives, the second takes negatives unsigned.
    assert_eq!(shown("0;[Red]-0", 0.0), (0, Sign::Absolute));
    assert_eq!(shown("0;[Red]-0", -7.0), (1, Sign::Absolute));
    // Three sections: the third takes zero.
    assert_eq!(shown("0;-0;\"z\"", 0.0), (2, Sign::Absolute));
    assert_eq!(shown("0;-0;\"z\"", -5.0), (1, Sign::Absolute));
    // Conditions: a matching first section takes its value with a minus sign if negative.
    assert_eq!(shown("[<-5]0;0.0", -10.0), (0, Sign::Minus));
    assert_eq!(shown("[<-5]0;0.0", -5.0), (1, Sign::Absolute));
    assert_eq!(shown("[>100]\"big \"0;0.00", -1234.5), (1, Sign::Absolute));
    assert_eq!(
        shown("[<0]\"neg \"0;[>100]\"big \"0;0", 150.0),
        (1, Sign::Absolute)
    );
    assert_eq!(
        shown("[<0]\"neg \"0;[>100]\"big \"0;0", -5.0),
        (0, Sign::Minus)
    );
}

#[test]
fn excel_padding_is_a_space_marked_with_its_width_character() {
    // Excel's `_c` pads with the width of `c`. The ODS form is the space that
    // LibreOffice writes, marked with the character it stands for.
    let pieces = parse_code("#,##0_)").unwrap();
    assert_eq!(
        pieces,
        vec![
            Piece::Number {
                min_int: 1,
                blanks: 0,
                grouping: true,
                decimals: 0,
                min_decimals: 0,
                blank_decimals: false,
            },
            Piece::Blank(')'),
        ]
    );
    let xml = ods_style_xml("N", &pieces).unwrap();
    assert_eq!(
        xml,
        "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" number:min-decimal-places=\"0\" number:min-integer-digits=\"1\" number:grouping=\"true\"/><number:text loext:blank-width-char=\")\"> </number:text></number:number-style>"
    );
    // LibreOffice's own form reads back to the same code.
    let libreoffice = "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" number:min-decimal-places=\"0\" number:min-integer-digits=\"1\" number:grouping=\"true\"/><number:text loext:blank-width-char=\")\"> </number:text></number:number-style>";
    assert_eq!(code_of(libreoffice), "#,##0_)");
    // Beside literal text LibreOffice merges the blank into the text, which then
    // starts with the blank's space.
    let merged = "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"2\" number:min-decimal-places=\"2\" number:min-integer-digits=\"1\"/><number:text loext:blank-width-char=\")\"> kg</number:text></number:number-style>";
    assert_eq!(code_of(merged), "0.00_)\"kg\"");
    // A marked text that is not a single space, or a width that is not one
    // character, is refused rather than guessed at.
    for (style, reason) in [
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\"/><number:text loext:blank-width-char=\")\">x</number:text></number:number-style>",
            "one space",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\"/><number:text loext:blank-width-char=\")\">kg  </number:text></number:number-style>",
            "one space",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\"/><number:text loext:blank-width-char=\")\">  </number:text></number:number-style>",
            "one space",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\"/><number:text loext:blank-width-char=\"ab\"> </number:text></number:number-style>",
            "one character",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\"/><number:text loext:fill=\"x\"> </number:text></number:number-style>",
            "text attribute",
        ),
    ] {
        let why = format_of(style).expect_err(style);
        assert!(why.contains(reason), "{style}: {why}");
    }
}

/// The pieces of a few shapes, read from the code, as the model keeps them.
#[test]
fn placeholders_fractions_and_fills_parse_to_their_pieces() {
    assert_eq!(
        parse_code("# ?/?").unwrap(),
        vec![Piece::Fraction {
            whole: Some(0),
            numerator: 1,
            zeros: false,
            denominator: Denominator::Digits(1),
        }]
    );
    assert_eq!(
        parse_code("0/100").unwrap(),
        vec![Piece::Fraction {
            whole: None,
            numerator: 1,
            zeros: true,
            denominator: Denominator::Fixed(100),
        }]
    );
    assert_eq!(
        parse_code("??0.0?").unwrap(),
        vec![Piece::Number {
            min_int: 3,
            blanks: 2,
            grouping: false,
            decimals: 2,
            min_decimals: 1,
            blank_decimals: true,
        }]
    );
    let digit = Piece::Number {
        min_int: 1,
        blanks: 0,
        grouping: false,
        decimals: 0,
        min_decimals: 0,
        blank_decimals: false,
    };
    assert_eq!(
        parse_code("0*-").unwrap(),
        vec![digit.clone(), Piece::Fill('-')]
    );
    assert_eq!(parse_code("*\\.0").unwrap(), vec![Piece::Fill('.'), digit]);
}

/// LibreOffice's own shapes for fractions, `?` placeholders and fills read to the codes
/// the model writes for them.
#[test]
fn libreoffice_shapes_read_to_their_codes() {
    for (style, code) in [
        // `# ?/?` and `?/?`: the whole part is an implied space after `min-integer-digits`.
        (
            "<number:number-style style:name=\"N\"><number:fraction number:min-integer-digits=\"0\" number:min-numerator-digits=\"1\" loext:max-numerator-digits=\"1\" number:min-denominator-digits=\"1\" number:max-denominator-value=\"9\"/></number:number-style>",
            "# ?/?",
        ),
        (
            "<number:number-style style:name=\"N\"><number:fraction number:min-numerator-digits=\"1\" loext:max-numerator-digits=\"1\" number:min-denominator-digits=\"1\" number:max-denominator-value=\"9\"/></number:number-style>",
            "?/?",
        ),
        (
            "<number:number-style style:name=\"N\"><number:fraction number:min-integer-digits=\"0\" number:min-numerator-digits=\"2\" loext:max-numerator-digits=\"2\" number:min-denominator-digits=\"2\" number:max-denominator-value=\"99\"/></number:number-style>",
            "# ??/??",
        ),
        // A fixed denominator; `0/100` is improper, with a zero numerator.
        (
            "<number:number-style style:name=\"N\"><number:fraction number:min-integer-digits=\"0\" number:min-numerator-digits=\"1\" loext:max-numerator-digits=\"1\" number:denominator-value=\"8\"/></number:number-style>",
            "# ?/8",
        ),
        (
            "<number:number-style style:name=\"N\"><number:fraction number:min-integer-digits=\"1\" number:min-numerator-digits=\"1\" loext:max-numerator-digits=\"1\" loext:zeros-numerator-digits=\"1\" number:denominator-value=\"100\"/></number:number-style>",
            "0/100",
        ),
        // An improper `?/10` that LibreOffice gives a blank integer placeholder.
        (
            "<number:number-style style:name=\"N\"><number:fraction number:min-integer-digits=\"1\" loext:max-blank-integer-digits=\"1\" number:min-numerator-digits=\"1\" loext:max-numerator-digits=\"1\" number:denominator-value=\"10\"/></number:number-style>",
            "?/10",
        ),
        // Decimal placeholders: the places past the minimum show a space.
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"2\" number:min-decimal-places=\"1\" number:decimal-replacement=\" \" number:min-integer-digits=\"1\"/></number:number-style>",
            "0.0?",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"2\" number:min-decimal-places=\"2\" number:min-integer-digits=\"3\" loext:max-blank-integer-digits=\"2\"/></number:number-style>",
            "??0.00",
        ),
        // The repeat-fill of an accounting format, and the fill-character's own form.
        (
            "<number:number-style style:name=\"N\"><number:fill-character>-</number:fill-character><number:number number:decimal-places=\"0\" number:min-decimal-places=\"0\" number:min-integer-digits=\"1\" number:grouping=\"true\"/></number:number-style>",
            "*-#,##0",
        ),
        (
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"1\" number:min-decimal-places=\"1\" number:min-integer-digits=\"1\"/><number:fill-character>x</number:fill-character></number:number-style>",
            "0.0*x",
        ),
    ] {
        assert_eq!(code_of(style), code, "{style}");
    }
    // LibreOffice writes the blank of `"-"_)` after the text, with a digit to tell it
    // from another blank of the same character. The text reads as the literal and blank.
    let trailing = "<number:number-style style:name=\"N\"><number:text>-</number:text><number:number number:decimal-places=\"0\" number:min-decimal-places=\"0\" number:min-integer-digits=\"2\" loext:max-blank-integer-digits=\"2\"/><number:text loext:blank-width-char=\")1\"> </number:text></number:number-style>";
    assert_eq!(code_of(trailing), "-??_)");
    // An improper fraction with a whole part and a space is refused.
    assert!(format_of("<number:number-style style:name=\"N\"><number:fraction number:min-integer-digits=\"0\" number:min-numerator-digits=\"1\" number:denominator-value=\"8\" number:min-denominator-digits=\"1\"/></number:number-style>").is_err());
}
