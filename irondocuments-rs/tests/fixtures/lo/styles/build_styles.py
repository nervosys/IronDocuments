# Builds the cell-style import fixtures (stage S2, ODS). Stdlib only.
#   python build_styles.py   -> looks.xlsx, plain.xlsx
#   soffice --headless --convert-to ods looks.xlsx plain.xlsx
#   soffice --headless --convert-to ods inherit.fods   (inherit.fods is a flat ODS
#     written by hand: parent-style chains, which xlsx cannot express, then
#     converted by LibreOffice)
# The .ods files are LibreOffice's output; the .xlsx files are LibreOffice's input.
import os
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))

CONTENT_TYPES = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
    '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
    '<Default Extension="xml" ContentType="application/xml"/>'
    '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
    '{sheets}'
    '<Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>'
    '</Types>'
)
ROOT_RELS = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
    '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>'
    '</Relationships>'
)
WB_RELS = (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
    '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
    '{rels}'
    '<Relationship Id="rIdS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>'
    '</Relationships>'
)

# Fonts, fills, borders and looks. Index 0 of each is the default.
FONTS = [
    '<font><sz val="11"/><name val="Calibri"/></font>',
    '<font><b/><sz val="11"/><name val="Calibri"/></font>',
    '<font><i/><sz val="11"/><name val="Calibri"/></font>',
    '<font><u/><sz val="11"/><name val="Calibri"/></font>',
    '<font><u val="double"/><sz val="11"/><name val="Calibri"/></font>',
    '<font><sz val="11"/><color rgb="FFFF0000"/><name val="Calibri"/></font>',
    '<font><sz val="14"/><name val="Arial"/></font>',
    '<font><strike/><sz val="11"/><name val="Calibri"/></font>',
    '<font><vertAlign val="superscript"/><sz val="11"/><name val="Calibri"/></font>',
    '<font><b/><i/><sz val="11"/><name val="Calibri"/></font>',
]
FILLS = [
    '<fill><patternFill patternType="none"/></fill>',
    '<fill><patternFill patternType="gray125"/></fill>',
    '<fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/><bgColor indexed="64"/></patternFill></fill>',
    '<fill><patternFill patternType="solid"><fgColor rgb="FFC0C0C0"/><bgColor indexed="64"/></patternFill></fill>',
]
THIN = '<{0} style="thin"><color rgb="FF000000"/></{0}>'
BORDERS = [
    '<border><left/><right/><top/><bottom/><diagonal/></border>',
    '<border>' + THIN.format("left") + THIN.format("right") + THIN.format("top")
    + THIN.format("bottom") + '<diagonal/></border>',
]
# (fontId, fillId, borderId, alignment xml or "")
XFS = [
    (0, 0, 0, ""),                                                # 0 default
    (1, 0, 0, ""),                                                # 1 bold
    (2, 0, 0, ""),                                                # 2 italic
    (3, 0, 0, ""),                                                # 3 underline
    (4, 0, 0, ""),                                                # 4 double underline
    (5, 0, 0, ""),                                                # 5 red text
    (0, 2, 0, ""),                                                # 6 yellow fill
    (0, 0, 1, ""),                                                # 7 thin border
    (0, 0, 0, '<alignment wrapText="1"/>'),                       # 8 wrap
    (0, 0, 0, '<alignment horizontal="center"/>'),                # 9 centre
    (0, 0, 0, '<alignment horizontal="right" vertical="top"/>'),  # 10
    (0, 0, 0, '<alignment horizontal="left" indent="2"/>'),       # 11 indent 2
    (6, 0, 0, ""),                                                # 12 Arial 14
    (7, 0, 0, ""),                                                # 13 strike
    (8, 0, 0, ""),                                                # 14 superscript
    (9, 2, 1, '<alignment horizontal="left"/>'),                  # 15 combined
    (0, 3, 0, ""),                                                # 16 grey fill
    (0, 0, 0, '<alignment horizontal="left"/>'),                  # 17 left
]


def styles_xml():
    def block(tag, items):
        return f'<{tag} count="{len(items)}">' + "".join(items) + f"</{tag}>"

    xfs = []
    for font, fill, border, align in XFS:
        attrs = f'numFmtId="0" fontId="{font}" fillId="{fill}" borderId="{border}" xfId="0"'
        if font:
            attrs += ' applyFont="1"'
        if fill:
            attrs += ' applyFill="1"'
        if border:
            attrs += ' applyBorder="1"'
        if align:
            xfs.append(f'<xf {attrs} applyAlignment="1">{align}</xf>')
        else:
            xfs.append(f"<xf {attrs}/>")
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        + block("fonts", FONTS)
        + block("fills", FILLS)
        + block("borders", BORDERS)
        + '<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>'
        + block("cellXfs", xfs)
        + '<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>'
        + "</styleSheet>"
    )


def cell(ref, value, style=0):
    s = f' s="{style}"' if style else ""
    if isinstance(value, str):
        return f'<c r="{ref}"{s} t="inlineStr"><is><t>{value}</t></is></c>'
    if value is None:
        return f'<c r="{ref}"{s}/>'
    return f'<c r="{ref}"{s}><v>{value}</v></c>'


def sheet_xml(cols, rows):
    col_xml = "<cols>" + "".join(cols) + "</cols>" if cols else ""
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        + col_xml + "<sheetData>" + "".join(rows) + "</sheetData></worksheet>"
    )


def write_package(path, sheets, styles=None):
    """sheets: list of (name, sheet xml)."""
    ns_r = 'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"'
    sheet_entries = "".join(
        f'<sheet name="{name}" sheetId="{i + 1}" r:id="rIdP{i + 1}" {ns_r}/>'
        for i, (name, _) in enumerate(sheets)
    )
    workbook = (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        "<sheets>" + sheet_entries + "</sheets></workbook>"
    )
    rels = "".join(
        '<Relationship Id="rIdP%d" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet%d.xml"/>'
        % (i + 1, i + 1)
        for i in range(len(sheets))
    )
    overrides = "".join(
        '<Override PartName="/xl/worksheets/sheet%d.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
        % (i + 1)
        for i in range(len(sheets))
    )
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("[Content_Types].xml", CONTENT_TYPES.format(sheets=overrides))
        z.writestr("_rels/.rels", ROOT_RELS)
        z.writestr("xl/workbook.xml", workbook)
        z.writestr("xl/_rels/workbook.xml.rels", WB_RELS.format(rels=rels))
        z.writestr("xl/styles.xml", (styles or styles_xml)())
        for i, (_, xml) in enumerate(sheets):
            z.writestr("xl/worksheets/sheet%d.xml" % (i + 1), xml)


def looks():
    labels = [
        ("bold", 1), ("italic", 2), ("underline", 3), ("double underline", 4),
        ("red", 5), ("yellow fill", 6), ("thin border", 7), ("wrap", 8),
        ("centre", 9), ("right top", 10), ("indent 2", 11), ("arial 14", 12),
        ("strike", 13), ("superscript", 14), ("combined", 15), ("grey fill", 16),
        ("left", 17),
    ]
    rows = []
    # One row per look: a label in A (default look), the sample in B.
    for n, (label, style) in enumerate(labels, start=1):
        rows.append('<row r="%d">' % n + cell("A%d" % n, label) + cell("B%d" % n, "sample", style) + "</row>")
    # Row 9 carries a row style (thin border) and a value.
    rows.append('<row r="9" s="7" customFormat="1">' + cell("A9", "row style") + "</row>")
    # Column E is bold, column G yellow; their cells carry no style of their own.
    for n in range(1, 6):
        rows.append('<row r="%d">' % (n + 20) + cell("E%d" % (n + 20), n) + cell("G%d" % (n + 20), n) + "</row>")
    cols = [
        '<col min="5" max="5" width="12" customWidth="1" style="1"/>',
        '<col min="7" max="7" width="12" customWidth="1" style="6"/>',
    ]
    return sheet_xml(cols, rows)


def wide():
    # A 16384-column sheet: every column carries a bold default; one value in it.
    cols = ['<col min="1" max="16384" width="9" customWidth="1" style="1"/>']
    rows = ['<row r="1">' + cell("A1", "first") + "</row>",
            '<row r="2">' + cell("B2", 2) + "</row>"]
    return sheet_xml(cols, rows)


def plain():
    rows = [
        '<row r="1">' + cell("A1", "Item") + cell("B1", "Amount") + "</row>",
        '<row r="2">' + cell("A2", "a") + cell("B2", 1.5) + "</row>",
        '<row r="3">' + cell("A3", "b") + cell("B3", 2) + "</row>",
    ]
    return sheet_xml([], rows)

# ---- BIFF8 (.xls) import fixtures: indexed colours, pattern and diagonal borders,
# protection, alignment options, and whole-column and whole-row formats. The
# .xls is LibreOffice's conversion of lines.xlsx; the xls and xlsx readers must
# give the same look for every cell (tests/xls_cell_styles.rs).
RICH_FONTS = [
    '<font><sz val="11"/><name val="Calibri"/></font>',
    '<font><b/><sz val="11"/><name val="Calibri"/></font>',
    '<font><sz val="12"/><color indexed="10"/><name val="Calibri"/></font>',
    '<font><i/><sz val="10"/><color indexed="12"/><name val="Arial"/></font>',
    '<font><strike/><u val="single"/><sz val="11"/><color rgb="FF00AA55"/><name val="Calibri"/></font>',
    '<font><b/><sz val="11"/><color indexed="22"/><name val="Calibri"/></font>',
    '<font><u val="double"/><sz val="11"/><name val="Calibri"/></font>',
    '<font><vertAlign val="subscript"/><sz val="11"/><name val="Calibri"/></font>',
]
RICH_FILLS = [
    '<fill><patternFill patternType="none"/></fill>',
    '<fill><patternFill patternType="gray125"/></fill>',
    '<fill><patternFill patternType="solid"><fgColor indexed="13"/><bgColor indexed="64"/></patternFill></fill>',
    '<fill><patternFill patternType="darkGray"><fgColor rgb="FF336699"/><bgColor rgb="FFFFFFFF"/></patternFill></fill>',
    '<fill><patternFill patternType="solid"><fgColor rgb="FFCCFFCC"/><bgColor indexed="64"/></patternFill></fill>',
    '<fill><patternFill patternType="lightGrid"><fgColor indexed="10"/><bgColor indexed="9"/></patternFill></fill>',
]
RICH_BORDERS = [
    '<border><left/><right/><top/><bottom/><diagonal/></border>',
    '<border><left style="thin"><color rgb="FF000000"/></left><right style="thin"><color rgb="FF000000"/></right>'
    '<top style="thin"><color rgb="FF000000"/></top><bottom style="thin"><color rgb="FF000000"/></bottom><diagonal/></border>',
    '<border><left style="medium"><color indexed="10"/></left><right/><top style="dashed"><color indexed="12"/></top>'
    '<bottom style="double"><color rgb="FF00AA55"/></bottom><diagonal/></border>',
    '<border><left/><right/><top/><bottom style="thick"><color auto="1"/></bottom>'
    '<diagonal style="thin"><color rgb="FF000000"/></diagonal></border>',
]
# (fontId, fillId, borderId, alignment xml or "", protection xml or "")
RICH_XFS = [
    (0, 0, 0, "", ""),                                                       # 0 default
    (1, 0, 0, "", ""),                                                       # 1 bold
    (2, 0, 0, "", ""),                                                       # 2 indexed red text
    (3, 0, 0, "", ""),                                                       # 3 indexed blue Arial italic
    (4, 0, 0, "", ""),                                                       # 4 strike, underline, rgb
    (5, 0, 0, "", ""),                                                       # 5 indexed grey bold
    (6, 0, 0, "", ""),                                                       # 6 double underline
    (7, 0, 0, "", ""),                                                       # 7 subscript
    (0, 2, 0, "", ""),                                                       # 8 solid indexed yellow
    (0, 3, 0, "", ""),                                                       # 9 dark grey pattern
    (0, 4, 0, "", ""),                                                       # 10 solid rgb
    (0, 5, 0, "", ""),                                                       # 11 light grid, indexed
    (0, 0, 1, "", ""),                                                       # 12 thin box
    (0, 0, 2, "", ""),                                                       # 13 mixed edges, indexed colours
    (0, 0, 3, "", ""),                                                       # 14 diagonal and thick bottom
    (0, 0, 0, '<alignment wrapText="1" vertical="top"/>', ""),               # 15 wrap, top
    (0, 0, 0, '<alignment horizontal="center" vertical="center"/>', ""),     # 16 centre, centre
    (0, 0, 0, '<alignment horizontal="right" indent="3"/>', ""),             # 17 right indent 3
    (0, 0, 0, '<alignment horizontal="left" textRotation="45"/>', ""),                         # 18 rotated 45
    (0, 0, 0, '<alignment horizontal="left" textRotation="255"/>', ""),                        # 19 stacked
    (0, 0, 0, '<alignment horizontal="left" textRotation="120"/>', ""),                        # 20 clockwise 30
    (0, 0, 0, '<alignment horizontal="left" vertical="bottom"/>', ""),       # 21 left bottom
    (0, 0, 0, '<alignment horizontal="justify" wrapText="1"/>', ""),         # 22 justify, wrap
    (0, 0, 0, '<alignment horizontal="fill"/>', ""),                         # 23 fill
    (0, 0, 0, '<alignment horizontal="centerContinuous"/>', ""),             # 24 centre across
    (0, 0, 0, '<alignment horizontal="distributed" vertical="justify"/>', ""),  # 25
    (0, 0, 0, '<alignment shrinkToFit="1"/>', ""),                           # 26 shrink to fit
    (0, 0, 0, "", '<protection locked="0"/>'),                               # 27 unlocked
    (0, 0, 0, "", '<protection hidden="1"/>'),                               # 28 hidden
    (1, 2, 1, '<alignment horizontal="center"/>', ""),                       # 29 combined
    (7, 5, 2, '<alignment wrapText="1" indent="1"/>', ""),                   # 30 combined, indexed
]


def rich_styles_xml():
    def block(tag, items):
        return f'<{tag} count="{len(items)}">' + "".join(items) + f"</{tag}>"

    xfs = []
    for font, fill, border, align, protection in RICH_XFS:
        attrs = f'numFmtId="0" fontId="{font}" fillId="{fill}" borderId="{border}" xfId="0"'
        inner = align + protection
        if inner:
            flags = ' applyAlignment="1"' if align else ""
            flags += ' applyProtection="1"' if protection else ""
            xfs.append(f"<xf {attrs}{flags}>{inner}</xf>")
        else:
            xfs.append(f"<xf {attrs}/>")
    return (
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
        '<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
        + block("fonts", RICH_FONTS)
        + block("fills", RICH_FILLS)
        + block("borders", RICH_BORDERS)
        + '<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>'
        + block("cellXfs", xfs)
        + '<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>'
        + "</styleSheet>"
    )


def rich():
    rows = []
    for n in range(len(RICH_XFS)):
        rows.append(
            '<row r="%d">' % (n + 1)
            + cell("A%d" % (n + 1), "xf %d" % n)
            + cell("B%d" % (n + 1), "sample", n)
            + "</row>"
        )
    return sheet_xml([], rows)


def lines():
    # Whole columns and rows carry looks: B is bold, E:F yellow, H to the last
    # column bold. Row 2 is formatted (a border); row 5 is formatted and red.
    cols = [
        '<col min="2" max="2" width="12" customWidth="1" style="1"/>',
        '<col min="5" max="6" width="12" customWidth="1" style="8"/>',
        '<col min="8" max="16384" width="9" customWidth="1" style="1"/>',
    ]
    rows = [
        '<row r="1">' + cell("A1", "plain") + cell("B1", 1) + "</row>",
        '<row r="2" s="12" customFormat="1">' + cell("A2", "row border", 12) + cell("C2", None, 12) + "</row>",
        '<row r="3">' + cell("A3", "b") + cell("D3", 2, 1) + cell("E3", 3, 16) + "</row>",
        '<row r="4">' + cell("A4", "y") + cell("F4", None, 15) + cell("G4", 4) + "</row>",
        '<row r="5" s="2" customFormat="1">' + cell("A5", "row red", 2) + cell("E5", "yellow red", 2)
        + cell("H5", None, 0) + "</row>",
        '<row r="6">' + cell("E6", None, 9) + cell("F6", None) + cell("B6", None, 1) + "</row>",
    ]
    return sheet_xml(cols, rows)


if __name__ == "__main__":
    write_package(os.path.join(HERE, "looks.xlsx"), [("Looks", looks()), ("Wide", wide())])
    write_package(os.path.join(HERE, "plain.xlsx"), [("Plain", plain())])
    write_package(os.path.join(HERE, "lines.xlsx"), [("Rich", rich()), ("Lines", lines())], rich_styles_xml)
    print("wrote looks.xlsx and plain.xlsx")
