# Builds the silent-loss fixtures. Run with openpyxl and Pillow importable, convert
# with LibreOffice from this directory, then add the frozen-pane copy:
#   python build_silent.py                 -> silent.xlsx, plain.xlsx
#   soffice --headless --convert-to xls silent.xlsx plain.xlsx
#   soffice --headless --convert-to ods silent.xlsx
#   python build_silent.py patched         -> frozen.xls, protected.xls (needs olefile)
# frozen.xls is silent.xls with the WINDOW2 fFrozen bit set, made by frozen()
# with olefile: LibreOffice does not write the frozen flag for this workbook.
import os
from io import BytesIO

from openpyxl import Workbook
from openpyxl.cell.rich_text import CellRichText, TextBlock
from openpyxl.cell.text import InlineFont
from openpyxl.comments import Comment
from openpyxl.drawing.image import Image
from openpyxl.formatting.rule import CellIsRule, ColorScaleRule, FormulaRule
from openpyxl.styles import Font, PatternFill
from openpyxl.worksheet.datavalidation import DataValidation
from openpyxl.workbook.protection import WorkbookProtection
from openpyxl.worksheet.table import Table
from PIL import Image as PilImage

HERE = os.path.dirname(os.path.abspath(__file__))


def silent():
    wb = Workbook()
    ws = wb.active
    ws.title = "Silent"
    ws["A1"] = "Header"
    ws["B1"] = "Value"
    ws["A2"] = 1
    ws["B2"] = CellRichText([TextBlock(InlineFont(b=True), "bold"), " plain"])
    ws["A3"] = 7
    ws["B3"] = 9
    for row in range(1, 10):
        ws.cell(row=row, column=3, value=row)
        ws.cell(row=row, column=4, value=row * 2)
    ws.conditional_formatting.add(
        "A1:B9", CellIsRule(operator="greaterThan", formula=["5"], fill=PatternFill("solid", fgColor="FFAAAA"))
    )
    ws.conditional_formatting.add("C1:C9", ColorScaleRule(start_type="min", start_color="FFFFFF", end_type="max", end_color="FF0000"))
    ws.conditional_formatting.add("D1:D9", FormulaRule(formula=["D1>4"], font=Font(bold=True)))
    dv_list = DataValidation(type="list", formula1='"a,b"', allow_blank=True)
    dv_list.add("E1:E5")
    dv_whole = DataValidation(type="whole", operator="between", formula1="1", formula2="10")
    dv_whole.add("F1:F5")
    ws.add_data_validation(dv_list)
    ws.add_data_validation(dv_whole)
    ws["A2"].comment = Comment("checked by the auditor", "auditor")
    buffer = BytesIO()
    PilImage.new("RGB", (8, 8), (200, 30, 30)).save(buffer, format="PNG")
    buffer.seek(0)
    picture = Image(buffer)
    picture.anchor = "H2"
    ws.add_image(picture)
    ws.auto_filter.ref = "A1:B3"
    ws.protection.sheet = True
    ws.row_dimensions[5].outlineLevel = 1
    ws.column_dimensions["G"].outlineLevel = 1
    ws.freeze_panes = "A2"
    ws["A12"] = "Name"
    ws["B12"] = "Qty"
    ws["A13"] = "x"
    ws["B13"] = 3
    table = Table(displayName="Stock", ref="A12:B13")
    ws.add_table(table)
    wb.security = WorkbookProtection(lockStructure=True)
    wb.save(os.path.join(HERE, "silent.xlsx"))


def plain():
    wb = Workbook()
    ws = wb.active
    ws.title = "Plain"
    ws["A1"] = "Item"
    ws["B1"] = "Amount"
    ws["A1"].font = Font(bold=True)
    for row in range(2, 6):
        ws.cell(row=row, column=1, value=f"row {row}")
        ws.cell(row=row, column=2, value=row * 10)
    wb.save(os.path.join(HERE, "plain.xlsx"))


def patched():
    """Copies of silent.xls that carry two things LibreOffice does not write here.

    frozen.xls: the Silent sheet's WINDOW2 record with fFrozen (0x0008) set.
    protected.xls: a globals PROTECT record with fLock set. It overwrites the
    two-byte BOOKBOOL record (0x00DA, at offset 0xF4 of the stream), which the
    reader does not use, so the record keeps its length.
    """
    import shutil

    import olefile

    source = os.path.join(HERE, "silent.xls")

    def patch(target, edit):
        shutil.copyfile(source, target)
        ole = olefile.OleFileIO(target, write_mode=True)
        stream = bytearray(ole.openstream("Workbook").read())
        edit(stream)
        ole.write_stream("Workbook", bytes(stream))
        ole.close()

    def freeze(stream):
        # The record at 3694 is WINDOW2; its body, the flags, starts at 3698.
        assert stream[3694:3696] == b"\x3e\x02", stream[3694:3696].hex()
        flags = int.from_bytes(stream[3698:3700], "little") | 0x0008
        stream[3698:3700] = flags.to_bytes(2, "little")

    def protect(stream):
        assert stream[0xF4:0xF6] == b"\xda\x00", stream[0xF4:0xF6].hex()
        stream[0xF4:0xF6] = b"\x12\x00"  # PROTECT
        stream[0xF8:0xFA] = b"\x01\x00"  # fLock

    patch(os.path.join(HERE, "frozen.xls"), freeze)
    patch(os.path.join(HERE, "protected.xls"), protect)


if __name__ == "__main__":
    import sys

    if sys.argv[1:] == ["patched"]:
        patched()
    else:
        silent()
        plain()
