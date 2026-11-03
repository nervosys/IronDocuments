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
        ("0.0E+00", "'e'"),
        ("General", "'g'"),
        ("@", "'@'"),
        ("_(0.00", "'_'"),
        ("ddddd", "'ddddd'"),
        ("yyy", "'yyy'"),
        ("0 0", "more than one number"),
        ("00:00.00", "more than one number"),
        ("0.00%%", "more than one percent"),
        ("%", "percent sign needs a number"),
        ("[$€-407]", "no number"),
        ("ss.00", "cannot also show a number"),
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
    let why =
        format_of("<number:text-style style:name=\"N\"><number:text-content/></number:text-style>")
            .unwrap_err();
    assert!(why.contains("text formats"), "{why}");
}

#[test]
fn ods_data_styles_that_cannot_be_expressed_are_refused_with_a_reason() {
    for (style, reason) in [
        (
            "<number:number-style style:name=\"N\"><number:scientific-number number:decimal-places=\"1\"/></number:number-style>",
            "scientific-number",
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
            "<number:number-style style:name=\"N\"><style:text-properties fo:color=\"#ff0000\"/><number:number number:decimal-places=\"0\"/></number:number-style>",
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
            "<number:number-style style:name=\"N\"><number:number number:decimal-places=\"0\" number:min-integer-digits=\"0\"/></number:number-style>",
            "integer digit",
        ),
        (
            "<number:date-style style:name=\"N\" number:calendar=\"hijri\"><number:year/></number:date-style>",
            "calendars",
        ),
        (
            "<number:time-style style:name=\"N\"><number:seconds number:style=\"long\" number:decimal-places=\"1\"/></number:time-style>",
            "fractional seconds",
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
