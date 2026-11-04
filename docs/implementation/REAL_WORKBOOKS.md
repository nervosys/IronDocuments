# Real workbooks: fidelity gate

The Stage 3 exit gate asks for "a real Excel/LibreOffice workbook round-trips with
fidelity losses reported". This file records the first run of that check on
spreadsheets authored by other software, what it found, what was fixed, and what
remains.

The gate is `irondocuments-rs/tests/real_workbooks.rs`. It is ignored by default
and reads every spreadsheet in the directory named by `IRON_REAL_DIR`:

```text
IRON_REAL_DIR=<dir> cargo test --test real_workbooks -- --ignored --nocapture
```

For each file it runs, in order: import (`Document::open_with_hint`, then
`agent_ops::workbook_of`); a recalculation on a copy, compared with the values the
producer cached (`calc::recalculate`, `RecalcReport`); export to xlsx and to ods,
each reopened and compared cell by cell with the imported workbook (values,
formulas, cells dropped or added); and one row insert through the executor, saved as
ADF and reloaded, compared with the live state. The test asserts nothing about
individual files. Refusals, disagreements and lossy exports are the findings.

## Corpus

No personal or financial file was used. A sweep of the user profile (excluding
caches, build output, and the AppData application data except its program and
package directories) found no spreadsheets outside software installs and the
repository. Files whose names mark them as sensitive were not used.

| Source | Files | Producer |
| --- | --- | --- |
| LibreOffice help samples | `conditionalformatting.ods`, `functions_ifs.ods`, `function_fourier.ods`, `imtrigon.ods`, `trigon.ods`, `pivot.ods`, `statistics_data.ods` | LibreOffice 6.0 to 25.2 and development builds |
| LibreOffice install | `opencl/cl-test.ods` | LibreOffice development build |
| Microsoft Office install | `vfs/Windows/SHELLNEW/EXCEL12.XLSX` (empty template), `Office16/SAMPLES/SOLVSAMP.XLS` | Excel, Excel 97-2003 format |
| NVIDIA CUDA toolkit | `CUDA_Occupancy_Calculator.xls` | Excel 97-2003 format |
| Go module cache | `h2non/filetype` fixture `sample.xlsx` | Excel Online |
| Repository fixtures | `tests/fixtures/book.xlsx`, `cells.xlsx`, `ledger.xlsx` | Excel |
| Repository fixtures | `tests/fixtures/lo/book.xlsx`, `cells.xlsx`, `ledger.xlsx` | LibreOffice 26.8 |
| Generated here with LibreOffice 26.8 | `gen-lo-sales` and `gen-lo-errors`, as xlsx and ods | LibreOffice 26.8 |

The two generated workbooks were written as flat ODS by a script and converted by
LibreOffice. `gen-lo-sales` has three sheets and 66 formulas: SUMIF, COUNTIF,
SUMIFS, AVERAGEIF, VLOOKUP, INDEX/MATCH, UPPER, LEFT, CONCATENATE, MONTH, YEAR, a
defined name used in a formula, a merged title, a percentage column, a date
column, column widths and frozen panes. `gen-lo-errors` holds the error values
(`#DIV/0!`, `#N/A`), IFERROR, a boolean and a reference to a sheet that does not
exist. The fixtures named `secret` were skipped by name. The repository `.ods`
fixtures carry a generator string that does not fit an Excel-written ODS, so their
origin is unclear and they were not used.

Twenty-two files were used. Eight are refused on import; the table below records
the outcome for each.

## Results

Run after the fixes listed below. Columns: sheets, cells, formulas, whether the
file was imported, formulas whose recomputed value differs from the cached value,
formulas that call an unimplemented function, unparsed formulas, and the number of
differences after export to xlsx and to ods. `ERR` means the export failed.

```text
file                                     producer                   shs  cells forms imported disag unsup  unp cyc   xlsx    ods
gen-lo-errors.ods                        LibreOffice/26.8.1.1$Windo   0      0     0 REFUSED      0     0    0   0      -      -
gen-lo-errors.xlsx                       LibreOffice/26.8.1.1$Windo   1     22     9 yes          0     0    2   0      0      0
gen-lo-sales.ods                         LibreOffice/26.8.1.1$Windo   3    200    66 yes          0     0    0   0      0      0
gen-lo-sales.xlsx                        LibreOffice/26.8.1.1$Windo   3    200    66 yes          0     0    0   0      0      0
gomod-filetype-sample.xlsx               Microsoft Excel Online       1      2     0 yes          0     0    0   0      0      0
lohelp-cl-test.ods                       LibreOfficeDev/6.2.0.0.alp   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-conditionalformatting.ods         LibreOffice/7.4.1.2$Linux_   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-function_fourier.ods              LibreOfficeDev/6.4.0.0.alp   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-functions_ifs.ods                 LibreOffice/6.0.5.2$Linux_   1    180    24 yes          0    12    0   0      0      0
lohelp-imtrigon.ods                      LibreOffice/6.0.3.2$Linux_   1    120    60 yes          0    60    0   0      0      0
lohelp-pivot.ods                         LibreOfficeDev/6.1.0.0.alp   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-statistics_data.ods               LibreOffice/25.2.3.2$Linux   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-trigon.ods                        LibreOffice/6.0.3.2$Linux_   1     86    21 yes          0    21    0   0      0      0
nvidia-CUDA_Occupancy_Calculator.xls     BIFF (binary .xls)           0      0     0 REFUSED      0     0    0   0      -      -
office-EXCEL12.xlsx                      Microsoft Excel              1      0     0 yes          0     0    0   0      0      0
office-SOLVSAMP.xls                      BIFF (binary .xls)           0      0     0 REFUSED      0     0    0   0      -      -
repo-excel-book.xlsx                     Microsoft Excel              2     15     1 yes          0     0    0   0      0      0
repo-excel-cells.xlsx                    Microsoft Excel              1     21     3 yes          0     0    0   0      0      0
repo-excel-ledger.xlsx                   Microsoft Excel              2     19     3 yes          0     0    0   0      0      0
repo-lo-book.xlsx                        LibreOffice/26.8.0.3$Windo   2     15     1 yes          0     0    0   0      0      0
repo-lo-cells.xlsx                       LibreOffice/26.8.0.3$Windo   1     21     3 yes          0     0    0   0      0    ERR
repo-lo-ledger.xlsx                      LibreOffice/26.8.0.3$Windo   2     19     3 yes          0     0    0   0      0    ERR
```

Totals: 14 of 22 imported. Of the 14, all formulas agree with the cached values
(0 disagreements). Two formulas are unparsed, both in `gen-lo-errors.xlsx`, where
the reference is to a sheet that does not exist and LibreOffice wrote it as text.
Structural edits: 14 of 14 imported files reload to the live state (0 replay
differences). Round-trip differences: 0 for every export that succeeded. Two
exports fail (`repo-lo-cells`, `repo-lo-ledger`). Eight files are refused on import.

The zero disagreements are a weak result on their own. For the LibreOffice files
the cached values were computed by LibreOffice, and for the Excel files by Excel,
so the check compares our engine with each producer on the formulas we implement.
Formulas that call unimplemented functions are excluded from that comparison.

## Refusals and gaps, by reason

Import refusals (8 files, after the fixes):

| Count | Reason | Files |
| --- | --- | --- |
| 2 | Excel 97-2003 (BIFF) has no cell model; the reader refuses it | `office-SOLVSAMP.xls`, `CUDA_Occupancy_Calculator.xls` |
| 2 | Text section in a number format (`@`) is not implemented | `lohelp-conditionalformatting.ods`, `lohelp-statistics_data.ods` |
| 1 | Number format element `scientific-number` is not implemented | `lohelp-cl-test.ods` |
| 1 | Merged or matrix cells (array formulas, `number-matrix-*`) | `lohelp-function_fourier.ods` |
| 1 | Unsupported cell content (pivot table, `draw:frame`) | `lohelp-pivot.ods` |
| 1 | Defined name refers to a missing sheet (LibreOffice wrote `#REF!`) | `gen-lo-errors.ods` |

The last refusal is correct behaviour. The name has no valid target.

Export failures (2 files, both ODS): a text format (`@`) and a scientific format
(`0.00E+00`) are not written by the ODS writer.

Unimplemented functions, by formula count. Each of these appears in a single file:

| Formulas | Function | File |
| --- | --- | --- |
| 20 each | IMAGINARY, IMREAL | `lohelp-imtrigon.ods` |
| 2 each | IMCOS, IMCOSH, IMCOT, IMCSC, IMCSCH, IMSEC, IMSECH, IMSIN, IMSINH, IMTAN | `lohelp-imtrigon.ods` |
| 12 | FORMULA | `lohelp-functions_ifs.ods` |
| 1 each | ACOS, ACOSH, ACOT, ACOTH, ASIN, ASINH, ATAN, ATAN2, ATANH, COS, COSH, COT, COTH, CSC, CSCH, SEC, SECH, SIN, SINH, TAN, TANH | `lohelp-trigon.ods` |

The trigonometric family is the cheapest next step: 21 functions, all over
numbers, and one file would then recalculate in full. The complex-number family
(IM*) and FORMULA need more work.

## What was fixed

Ordered by the number of files each blocked.

1. **`style:repeat-content="false"` on a cell style was refused.** LibreOffice writes
   this on every cell style. The value is the default and changes nothing, so it is
   now accepted. The value `true` is still refused. Seven files were blocked by it.
   (`src/formats/odf/numbers.rs`, `cell_style_child_reason`)
2. **A number format on a column or row default cell style was refused.** Cells with
   no style of their own now take the format of their row's or column's default
   style, as they do in the spreadsheet that wrote the file. A blank cell does not
   take it, so a formatted column does not create cells. A repeated cell takes the
   default of its first column; if its other columns differ and the cell has
   content, it is refused by name. (`src/formats/odf/workbook.rs`, `cell`,
   `worksheet`; the old refusal test was rewritten to check the formats are applied.)
3. **Error cells.** ODS error cells read as the Excel error when LibreOffice wrote
   an Excel name (`#DIV/0!`, `#N/A`, and so on). LibreOffice's own codes such as
   `Err:510` are still refused. Error cells are written to ODS as LibreOffice writes
   them, so xlsx to ods export no longer fails on them. Three exports were blocked
   by them. (`workbook.rs`, `writer_ods.rs`)

Smaller fixes made in the same pass, each blocking one file:

4. **Sheet-qualified references without `$`.** LibreOffice writes `[Sales.$G$3:.$G$14]`
   for a range on another sheet. The reader accepted only `[$Sales.$G$3]`, so every
   multi-sheet LibreOffice workbook with a cross-sheet range was refused as "unsupported
   formula syntax". (`src/odf_formula.rs`, `reference`)
5. **`COM.MICROSOFT.` functions.** LibreOffice writes Excel 2010 functions such as
   `MAXIFS` in this namespace. The namespace is dropped, so they resolve to the
   engine's functions. (`src/odf_formula.rs`, `from_odf`)
6. **Covered cells with a style.** LibreOffice writes a style on covered cells of a
   merge (borders and fills). A covered cell holds nothing, so the style is accepted.
7. **`style:text-overline-*` properties** are presentation formatting, like underline,
   and are ignored.
8. **Refusal messages name the attribute**, so a refusal can be triaged without
   reading the source.

After these fixes, `gen-lo-sales.ods` imports with 66 formulas, agrees with
LibreOffice's values, and round-trips to xlsx and ods with no differences.

## What remains

- **Import refusals:** BIFF `.xls` (no cell model); text and scientific number
  formats; array (matrix) formulas; pivot tables; defined names that refer to nothing
  (correct refusal).
- **Export gaps:** text (`@`) and scientific number formats are not written to ODS.
- **Functions:** the trigonometric family (21 functions), the IM* complex-number
  family, and FORMULA. Still unreported in this run: functions that appear only in
  files that are refused on import.
- **Loss reporting:** presentation formatting (font, fill, borders, alignment) is
  read and ignored on ODS import, as the xlsx reader ignores it. Nothing reports the
  loss, because no loss-report channel exists yet. This is recorded in
  `COMPLETION_ROADMAP.md`.
- **Structural edit check:** the gate confirms that a saved and reloaded edit replays
  to the live state. It does not check the row shift itself; that is covered by
  `tests/structural_edit.rs`.
- **Excel's side is its cache, not a run:** Excel is not installed here, so for the
  Excel files the oracle is the cached value Excel stored.

## Reproducing

The corpus lives outside the repository. To rebuild the set, copy the files named
above into one directory and run the command at the top of this file. The two
generated workbooks come from a flat-ODS generator script kept outside the
repository, and are converted by LibreOffice; they are not committed.
