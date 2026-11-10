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

Twenty-two files were used. Seven are refused on import; the table below records
the outcome for each.

## Results

Run 7, after the fixes listed below and the text, scientific-format, trigonometric,
complex-number and FORMULA work. Columns: sheets, cells, formulas, whether the file
was imported, formulas whose recomputed value differs from the cached value, formulas
that call an unimplemented function, unparsed formulas, cyclic formulas, and the
number of differences after export to xlsx and to ods. `ERR` means the export failed.

```text
file                                     producer                   shs  cells forms imported disag unsup  unp cyc   xlsx    ods
gen-lo-errors.ods                        LibreOffice/26.8.1.1$Windo   0      0     0 REFUSED      0     0    0   0      -      -
gen-lo-errors.xlsx                       LibreOffice/26.8.1.1$Windo   1     22     9 yes          0     0    2   0      0      0
gen-lo-sales.ods                         LibreOffice/26.8.1.1$Windo   3    200    66 yes          0     0    0   0      0      0
gen-lo-sales.xlsx                        LibreOffice/26.8.1.1$Windo   3    200    66 yes          0     0    0   0      0      0
gomod-filetype-sample.xlsx               Microsoft Excel Online       1      2     0 yes          0     0    0   0      0      0
lohelp-cl-test.ods                       LibreOfficeDev/6.2.0.0.alp   1    141    79 yes          5    10    0   0      0      0
lohelp-conditionalformatting.ods         LibreOffice/7.4.1.2$Linux_   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-function_fourier.ods              LibreOfficeDev/6.4.0.0.alp   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-functions_ifs.ods                 LibreOffice/6.0.5.2$Linux_   1    180    24 yes          0     0    0   0      0      0
lohelp-imtrigon.ods                      LibreOffice/6.0.3.2$Linux_   1    120    60 yes          0     0    0   0      0      0
lohelp-pivot.ods                         LibreOfficeDev/6.1.0.0.alp   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-statistics_data.ods               LibreOffice/25.2.3.2$Linux   0      0     0 REFUSED      0     0    0   0      -      -
lohelp-trigon.ods                        LibreOffice/6.0.3.2$Linux_   1     86    21 yes          0     0    0   0      0      0
nvidia-CUDA_Occupancy_Calculator.xls     BIFF (binary .xls)           0      0     0 REFUSED      0     0    0   0      -      -
office-EXCEL12.xlsx                      Microsoft Excel              1      0     0 yes          0     0    0   0      0      0
office-SOLVSAMP.xls                      BIFF (binary .xls)           0      0     0 REFUSED      0     0    0   0      -      -
repo-excel-book.xlsx                     Microsoft Excel              2     15     1 yes          0     0    0   0      0      0
repo-excel-cells.xlsx                    Microsoft Excel              1     21     3 yes          0     0    0   0      0      0
repo-excel-ledger.xlsx                   Microsoft Excel              2     19     3 yes          0     0    0   0      0      0
repo-lo-book.xlsx                        LibreOffice/26.8.0.3$Windo   2     15     1 yes          0     0    0   0      0      0
repo-lo-cells.xlsx                       LibreOffice/26.8.0.3$Windo   1     21     3 yes          0     0    0   0      0      0
repo-lo-ledger.xlsx                      LibreOffice/26.8.0.3$Windo   2     19     3 yes          0     0    0   0      0      0
```

Totals: 15 of 22 imported. Of the 15, 14 files agree with the cached values on every
formula. The five disagreements are all in `lohelp-cl-test.ods`, a LibreOffice
development build, which caches `1/0` as `#NUM!` in cells I24 to I28; the release
LibreOffice used here gives `#DIV/0!`, which is what we compute and keep. The same
file has ten formulas that call unimplemented functions (ERROR.TYPE and
LEGACY.NORMSDIST, five each); those are excluded from the comparison. Two formulas
are unparsed, both in `gen-lo-errors.xlsx`, where the reference is to a sheet that
does not exist and LibreOffice wrote it as text. Structural edits: 15 of 15 imported
files reload to the live state (0 replay differences). Round-trip differences: 0 for
every export that succeeded. Export failures: 0. Seven files are refused on import.

The disagreement count is a weak result on its own. For the LibreOffice files the
cached values were computed by LibreOffice, and for the Excel files by Excel, so the
check compares our engine with each producer on the formulas we implement.
Formulas that call unimplemented functions are excluded from that comparison.

## Refusals and gaps, by reason

Import refusals (7 files):

| Count | Reason | Files |
| --- | --- | --- |
| 2 | Excel 97-2003 (BIFF): superseded. Both files now import or refuse by name; see "BIFF (.xls) files, 2026-11-06" | `office-SOLVSAMP.xls`, `CUDA_Occupancy_Calculator.xls` |
| 2 | Unsupported cell content (pivot table, `draw:frame`, `draw:image`, `draw:object`) | `lohelp-pivot.ods`, `lohelp-statistics_data.ods` |
| 1 | Unsupported worksheet structure (calcext conditional formats) | `lohelp-conditionalformatting.ods` |
| 1 | Matrix (array) formulas (`number-matrix-*`) | `lohelp-function_fourier.ods` |
| 1 | Unsupported defined-name expression (the name refers to a sheet that does not exist; LibreOffice wrote `#REF!`) | `gen-lo-errors.ods` |

The last refusal is correct behaviour. The name has no valid target.

Export failures: none. Two ODS exports failed before the text and scientific
number formats were written (`repo-lo-cells`, `repo-lo-ledger`); both now succeed
with no differences.

Unimplemented functions: none in the imported files. Before this run, 93 formulas
called unimplemented functions: IM* (60, in `lohelp-imtrigon.ods`), trigonometric
(21, in `lohelp-trigon.ods`) and FORMULA (12, in `lohelp-functions_ifs.ods`). All are
now implemented. The one file that still calls unimplemented functions is
`lohelp-cl-test.ods`:

| Formulas | Function | File |
| --- | --- | --- |
| 5 | ERROR.TYPE | `lohelp-cl-test.ods` |
| 5 | LEGACY.NORMSDIST | `lohelp-cl-test.ods` |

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

Added in the text, scientific-format and function pass:

9. **Text (`@`) and scientific number formats** (`0.00E+00`, `0.0E+0`, `##0.0E+0`) are
   read from ODS styles, written to ODS, and used by `TEXT()`. A bare `#` digit
   placeholder is supported, so `TEXT(0.5,"#")` is "1". Blocked two imports
   (`lohelp-conditionalformatting.ods` and `lohelp-statistics_data.ods` had reached
   the text format; `lohelp-cl-test.ods` the scientific one), and the two ODS export
   failures. (`src/formats/odf/numbers.rs`, `src/calc.rs`, `src/writer_ods.rs`)
10. **Trigonometric and hyperbolic functions** (SIN to CSCH, ATAN2, ACOT, ACOTH,
    DEGREES, RADIANS) with Excel's domain errors. `lohelp-trigon.ods` now recalculates
    in full, with no disagreements. (`src/calc.rs`)
11. **Complex-number family** (COMPLEX, IMREAL, IMAGINARY, IMABS, IMARGUMENT,
    IMCONJUGATE, IMSUM, IMPRODUCT, IMSUB, IMDIV, IMPOWER, IMSQRT and the unary IM
    functions). `lohelp-imtrigon.ods` now recalculates in full. Cached complex text
    from LibreOffice uses decimal commas and differs in the last digit, so complex text
    is compared by value with a relative tolerance of 1e-9; other text is still compared
    exactly, and `"007"` still differs from `"7"`. (`src/calc.rs`, `complex_close`)
12. **FORMULA** returns `=` and the stored formula text of the referenced cell, and
    `#N/A` when the cell has no formula. `lohelp-functions_ifs.ods` now agrees with
    LibreOffice on all 12 of its FORMULA cells. (`src/calc.rs`, `formula_text`)

## Re-check of the refusals (after sheet-scoped names and dangling references)

Re-checked against the code, not re-run on the corpus (it is not in this checkout).
Of the seven import refusals, one is lifted: \`gen-lo-errors.ods\`, refused as "unsupported
defined-name expression". LibreOffice writes a name whose sheet was deleted as \`#ref!\`
with no formula prefix; the import now reads that as \`#REF!\`, which is what the name
evaluates to. Reproduced with a LibreOffice 26.8.1.1 file (\`tests/lo_deleted_names.rs\`).
The file itself was not re-imported, so its other content is unverified; its xlsx twin
imports with two unparsed formulas. The other six stay refused:

| Count | Reason | Files | Why not lifted |
| --- | --- | --- | --- |
| 2 | BIFF (binary .xls): superseded, see the BIFF section | \`office-SOLVSAMP.xls\`, \`CUDA_Occupancy_Calculator.xls\` | Now typed (`formats/legacy/xls_cells.rs`); the CUDA file now imports (4 sheets, 4,207 cells); its `SINGLE` array formulas are formulas (2026-11-07), and its import notes are grouped per sheet (data tables, external-workbook names); array formulas are kept as formulas only where the engine agrees, otherwise as cached values (commit 8f9a2ff) |
| 2 | Unsupported cell content (pivot table, drawing frames) | \`lohelp-pivot.ods\`, \`lohelp-statistics_data.ods\` | Dropping the content would change the sheet |
| 1 | Conditional formats (calcext) | \`lohelp-conditionalformatting.ods\` | Not modelled |
| 1 | Matrix (array) formulas | \`lohelp-function_fourier.ods\` | Not modelled; refused by name |

Also not lifted: a name written as \`#ref!A1\` (the cell form); no file in the corpus is known
to use it.

## What remains

- **Import refusals:** array (matrix) formulas, including in BIFF `.xls`; pivot
  tables and drawing frames inside cells; conditional formats; defined names that
  refer to nothing (correct refusal).
- **Functions:** ERROR.TYPE and LEGACY.NORMSDIST, both only in `lohelp-cl-test.ods`.
  These are outside the scope of this pass.
- **LibreOffice development build:** `lohelp-cl-test.ods` caches `1/0` as `#NUM!`.
  We keep `#DIV/0!`, which the release LibreOffice gives. This is recorded here and
  not changed.
- **Documented convention differences** (Excel's behaviour kept where LibreOffice
  differs; each is recorded in `COMPLETION_ROADMAP.md` and in the tests): `#DIV/0!`
  for COT, CSC, COTH and CSCH at zero and ATAN2(0,0); `#NUM!` for out-of-domain
  inverse functions, where LibreOffice gives `Err:502`; IMPOWER with an exact integer
  power, where LibreOffice uses the polar form.
- **General-format text:** fixed in the merge and number pass. `format_number`
  follows LibreOffice's text conversion (see COMPLETION_ROADMAP.md). Excel's
  threshold for large integers was not checked, as Excel is not available here.
- **Loss reporting:** presentation formatting (font, fill, borders, alignment) is
  read and ignored on ODS import, as the xlsx reader ignores it. Nothing reports the
  loss, because no loss-report channel exists yet. This is recorded in
  `COMPLETION_ROADMAP.md`.
- **Structural edit check:** the gate confirms that a saved and reloaded edit replays
  to the live state. It does not check the row shift itself; that is covered by
  `tests/structural_edit.rs`.
- **Excel's side is its cache, not a run:** Excel is not installed here, so for the
  Excel files the oracle is the cached value Excel stored.

## Totals

22 files; 15 imported; 7 refused (2 BIFF, 2 unsupported cell content, 1 worksheet
structure, 1 matrix, 1 defined name); 5 disagreements (one LibreOffice development
build); 10 formulas with unimplemented functions (one file); 2 unparsed formulas; 0
round-trip differences; 0 export failures; 15 of 15 imported files pass the structural
edit replay.

## Reproducing

The corpus lives outside the repository. To rebuild the set, copy the files named
above into one directory and run the command at the top of this file. The two
generated workbooks come from a flat-ODS generator script kept outside the
repository, and are converted by LibreOffice; they are not committed.

## BIFF (.xls) files, 2026-11-06

Two Excel 97-2003 files from this machine, both Microsoft-written: `Office16/SAMPLES/SOLVSAMP.XLS` and the NVIDIA CUDA v13.3 `tools/CUDA_Occupancy_Calculator.xls`. Both exist here. They were run through `real_workbooks` in a directory of their own (`IRON_REAL_DIR`). Columns as in the results table above.

```text
file                                     producer                   shs  cells forms imported disag unsup  unp cyc   xlsx    ods
nvidia-CUDA_Occupancy_Calculator.xls     BIFF (binary .xls)           4   4207   923 yes          0     0    0   0      5    ERR
office-SOLVSAMP.xls                      BIFF (binary .xls)           7    880   151 yes          0     0    0   0     61    yes
```

- **CUDA_Occupancy_Calculator.xls:** imports as 4 sheets, 4,207 cells and 923 formulas. Calculator Q89 and R89, single-cell array formulas that use `SINGLE`, are now ordinary formulas (`SINGLE` is implicit intersection, now implemented) and recalculate to the cached values. Import notes: 2,935 data-table formulas (PtgTbl) are not read and keep their cached values, grouped as one line (`Calculator`, first G90, last R418); one defined name (`xxxx`) refers into another workbook (`CUDA_Occupancy_Calculator_reference.xls`) and is not imported. Recalculation agrees with the cached value on every formula (0 disagreements); the 13 `GPU Data` cells that disagreed before (`MAX(sm_20_SharedMem_Configs)` and similar, a defined name for a range inside an aggregate) now agree, after the engine fix checked in `tests/name_range_aggregates.rs` against LibreOffice. The xlsx round trip writes `_xlfn.SINGLE` and reads it back, and changes 5 text cells, which is the existing xlsx reader trim. The ODS export is refused by name (`a formula using SINGLE (implicit intersection) has no ODS form`), because Q89 and R89 use `SINGLE` inside an expression; a `SINGLE` that wraps a whole formula is dropped for ODS instead. No LibreOffice comparison run on this file.
- **SOLVSAMP.xls:** imports as 7 sheets, 880 cells and 151 formulas. Recalculation agrees with the cached values on every formula (0 disagreements, 0 unparsed). The structural edit replay is ok.
  - The xlsx round trip changes 61 text cells. The file stores leading and trailing spaces (for example `   Target cell`). The xls import keeps them as stored, and the xlsx writer writes them with `xml:space="preserve"`, but the xlsx reader trims text values on read. The xlsx reader's trimming is pre-existing and was not changed here, so the two readers now disagree on such text. This is a decision for the owner.
  - The ODS export now succeeds, and the file reopens as 7 sheets and 880 cells. Against LibreOffice's displayed text for the original (every sheet, `csv` with "as shown"), six sheets are identical. `Portfolio of Securities` differs in seven cells (rows 23 to 29): the original shows `1` and the export shows `TRUE`. The xls reader gives those formula results the boolean value, which Excel shows as TRUE; LibreOffice shows the stored number on import. Left as a reader decision. No refusal remains on export or reopen for this file.
  - Two causes of the earlier differences were fixed on the way: built-in ids 3, 4, 9, 10, 37-40 and 49 were dropped to General (see "Built-in number formats" below), and a formula cell with no format of its own inherited the percentage of the cells it refers to in LibreOffice (`Portfolio of Securities`, row 21, `16.44%` for `0.1644`). Such formula cells now carry an explicit General style on ODS export.

## Number format padding, 2026-11-07

Excel's `_c` (pad with the width of `c`) is written to ODS as LibreOffice writes it: a space carrying `loext:blank-width-char="c"`, which the reader also accepts, including the merged form LibreOffice uses beside literal text. TEXT shows the padding as one space. The fixture is `tests/fixtures/lo/number_blanks.{ods,xlsx}` (LibreOffice 26.8, both files), and `tests/number_blanks_ods.rs` checks the codes, the value round trip, and that LibreOffice's displayed text for the export equals its displayed text for the xlsx. That last check runs when `soffice` is found (`IRON_SOFFICE`, or the default Windows path) and passes here.

## Number format sections, 2026-11-07

Number formats now carry up to four sections (`pos;neg;zero;text`), conditions such as `[>100]` or `[<-5]`, and colour names such as `[Red]`. They are parsed for xlsx, xls and ODS, shown by `TEXT()`, written to ODS in LibreOffice's shape (a base style with `style:map` children for conditions, and a text style for four sections), and read back from ODS. The sign rules are LibreOffice's: a two-section negative shows its absolute value, a three-section zero takes the third section, a conditional negative gets a minus unless its section writes one, and a conditional minus is dropped when the value rounds to zero.

- Checked against LibreOffice 26.8 in three ways. A 238-case table (`src/calc.rs`, `section_formats_show_what_libreoffice_shows`) compares `TEXT()` with LibreOffice's displayed text. `tests/number_sections_ods.rs` pins 17 canonical codes, their LibreOffice display after export, and the round trip. Its fixtures are in `tests/fixtures/lo/sections/` (a subdirectory, so the chunk sweep does not read them; see below).
- Two cases of the table are excluded and documented in the test.
- Refused by name: a single section with a condition (`a single conditional section is not implemented`), and any section shape the reader cannot state. An unknown colour is refused, not guessed.
- Divergence kept: a single section with a negative value that rounds to zero keeps its minus (`-0`, as Excel shows it), where LibreOffice drops it.

SOLVSAMP.xls now exports (see the BIFF section above). Its `0.0`, `0.0%` and `0.000` formats were always exported. The `$`, parenthesis and `[Red]` formats now export as sections.

## Built-in number formats, 2026-11-07

ECMA-376 built-in ids with a fixed meaning now read as their codes on xls and xlsx (`formats::builtin_format_code`): 1-4, 9, 10, 37-40 and 49. Other built-ins still read as General: 5-8, 11-13, 41-44, 48 and 50-58 (locale currency and time forms, `0.00E+00`, fractions). Date built-ins (14-22, 27-36, 45-47) are kept as `builtin:N`, and the ODS writer still refuses them. That is the next refusal for a workbook that uses them.

## Column runs, 2026-11-07

A LibreOffice ODS whose trailing columns share a style (`number-columns-repeated="16381"`) is no longer refused. The reader keeps the runs and drops only default-width columns beyond the used area. The writer declares width-only columns without a grid cost. No ADF byte changed (the golden history test passes). Divergence kept: a default-width column beyond the used area is not written, so an empty default-width column with a style is lost on export.

## Known divergences, 2026-11-07

- `tests/fixtures/lo/scoped_names.ods`: `local*10` names a sheet-scoped name that is not in scope on its sheet. LibreOffice recalculates it to `#NAME?`. The model keeps the cached `10` that the file stores, and the export writes it. The test records this as a known divergence.
- Spreadsheet chunks (`generate_chunks`) are cut from the typeset pages, and a number that fills its column leaves no gap, so adjacent cells join (`-1234.5-1234.5`). `tests/chunk_coverage.rs` found this on the `number_sections` fixture. The fix is in the typesetter, which feeds the pixel-matched render, so it is an open decision. The fixture is in a subdirectory so the sweep does not read it.

Two findings outside the format code:

- The trailing-column finding above is resolved; see "Column runs". The fixtures are no longer exported from their xlsx twins.
- Built-in xlsx date ids are still refused on ODS export (see "Built-in number formats"). SOLVSAMP does not use them.

## Silent-loss audit 2026-11-07

The three spreadsheet readers (`.xlsx`, `.xls`, `.ods`) were checked feature by feature for what they drop without saying so. Each cell says what the reader does with the feature:

- **a**: imported into the cell model.
- **b**: refused, so the whole workbook is not imported. Named when the refusal names the feature, generic when it names only the structure.
- **c, noted**: dropped, and now recorded as an import note. Notes are grouped per sheet and kind (`ImportNotes`, `sheet::loss`), with counts and the first and last place.
- **c, silent**: dropped, not noted. The "Known silent losses" list below gives the exact place to detect each one.
- **n/a**: the format has no such feature.

Where a cell says "not checked", the reader was not exercised on that feature and the claim rests on reading the code, not on a fixture.

| Feature | xlsx | xls | ODS |
|---|---|---|---|
| Conditional formatting | c, noted | c, noted | b, generic (`calcext:conditional-formats` under the table: "unsupported worksheet structure") |
| Data validation | c, noted | c, noted | b, named ("validation is not implemented") |
| Comments and notes | c, noted | c, noted | b, generic (`office:annotation` in a cell: "unsupported cell content") |
| Hyperlinks beyond the target (tooltip, display text) | a for the target; c, silent for tooltip and display | a for the target; c, silent for tooltip and display | a for a single link; other attributes not checked |
| Autofilter | c, noted (the hidden rows it leaves stay hidden, and are imported) | c, noted (criteria not read) | b, generic (`table:database-ranges` at spreadsheet level, by reading; the fixture's refusal is at that level) |
| Sheet protection | c, noted | c, noted (password not read) | b, named (`unsupported authored attribute 'table:protected'`, by reading) |
| Workbook structure protection | c, noted (`lockStructure`) | c, noted (globals `PROTECT`, `fLock`) | not checked |
| Freeze panes | a (`frozen` and `frozenSplit`; a split pane is not a frozen one, by design) | c, noted (`WINDOW2` `fFrozen`; see below) | a (from `settings.xml`) |
| Print areas and titles | a (as the `_xlnm.Print_Area` and `_xlnm.Print_Titles` names) | a (built-in names 0x06 and 0x07) | not checked |
| Page setup, headers and footers, margins | c, silent | c, silent | not checked |
| Defined-name scope | a (`localSheetId`) | a (scoped `NAME` records) | a (names inside a table) |
| Rich-text runs in cells | c, noted (per cell; shared and inline strings) | c, noted (per cell; `LABELSST` rich entries and `RSTRING`) | b, named ("styled cell paragraphs are not implemented") |
| Images, drawings, charts | c, noted (one per anchor in each drawing part) | c, noted (`OBJ` types 1 to 9) | b, generic (`draw:frame` in a cell; `table:shapes` at table level) |
| Pivot tables | c, noted (worksheet relationship; cached values kept; not checked against a file written by Excel) | c, noted (`SXVIEW`; not checked against a real pivot) | b, generic (`table:data-pilot-tables`) |
| Sparklines | c, noted (`x14:sparklineGroup`) | n/a | n/a |
| Tables (ListObjects) | c, noted (table parts; cells kept, definition not read) | n/a | b, generic (database ranges) |
| Cell styles beyond number format (font, fill, border, alignment) | a / c, noted | a / c, noted | a for font, fill, border, alignment, indent, wrap, parent chains, column and row defaults; c, noted for the rest |
| Hidden rows and columns | a | a | a |
| Grouping and outline levels | c, noted (`outlineLevel` on rows and columns) | c, noted (`ROW` bits 0 to 2, `COLINFO` bits 8 to 10) | b, generic (`table:table-row-group`, not checked on a fixture) |
| Hidden sheets | a | a | a |
| Chart sheets | c, silent (see below) | c, noted (existing note) | n/a |

What each "noted" line says, and where it comes from:

- **Conditional formatting, xlsx:** `conditionalFormatting` and `cfRule`, in the sheet and in the `x14` extension. A data bar may be counted twice, once as its main rule and once as its extension. Extension rules have no range of their own and are placed as "extension rule (type)".
- **Conditional formatting, xls:** the `CONDFMT` record's rule count (`ccf`), placed at its first range. LibreOffice writes a `CONDFMT` with a count of 1 for a colour scale and no `CF` record after it, so the count is taken from `CONDFMT`, not from the `CF` records. The range is read as 16-bit columns (`parse_ref_u`); the 8-bit reading gave wrong ranges, and the fixture caught it.
- **Freeze panes, xls:** `WINDOW2` with `fFrozen` (0x0008). For `silent.xlsx`, LibreOffice's `.xls` carries no frozen flag and no `PANE` record, so the known freeze gap cannot be seen on the fixture and there is nothing to import from it. The note is checked on `frozen.xls`, a copy of that `.xls` with the flag set.
- **Data validation, xls:** one note per `DV` record, numbered as "rule N". The `DV` record's range list is not decoded, so the place is the rule's order, not a cell range.
- **Comments:** xlsx counts the legacy comments part (threaded comments are a second copy of the same comments). xls counts `NOTE` records and places them at their cell.
- **Drawings:** xlsx counts the anchors in each drawing part (charts, pictures and shapes alike) and places them at their `from` cell. xls counts `OBJ` records of drawn types, 1 to 9 (line, rectangle, oval, arc, chart, text box, button, picture, polygon). Comments (type 0x19), groups (0x00) and form controls and the filter buttons (0x0B to 0x14) are not counted.
- **Pivot tables:** xlsx counts worksheet relationships of type `pivotTable` and places each at its `location`. xls counts `SXVIEW` records. Neither has a fixture: the generator cannot write a pivot table, so both notes rest on the format, not on a file. They are the least-verified notes here.
- **Workbook protection:** xlsx `workbookProtection` with `lockStructure` set to 1 or true. LibreOffice writes an empty `workbookProtection` when nothing is locked, so the element alone is not a lock (`arrays.xlsx` has one). xls: the globals `PROTECT` with `fLock`. LibreOffice's `.xls` of the fixture has no such record, so the note is checked on `protected.xls`, a copy with the record set (it overwrites the two-byte `BOOKBOOL` record, which the reader does not use).
- **Rich text:** every cell whose text comes from a rich shared string or an inline string with runs. The text is kept; the run formatting is not.
- **Cell styles, ODS:** text or cell shadow, outline or relief; text rotation or direction; a first-line indent; an underline colour; a line or border style drawn approximately; formatting the reader cannot read; empty formatted cells beyond the import limit; formatting of cells covered by a merge; a cell reset to the default inside a formatted row or column; and looks past 65,535. Each is one line per sheet and kind (`sheet::loss`), placed at the first cell that uses the look.
- **Cell styles, xls:** a non-solid pattern fill, a diagonal border, cell protection (`locked`, `hidden`), font effects (shadow, outline, condensed, extended), named cell styles (kept as their looks, names not imported), the default font face and size, looks beyond the 65,535 cap (kept as the default), and cells reset to the default inside a formatted row or column (they show the row or column format). Each kind is one grouped note per sheet.
- **Cell styles, xlsx:** a gradient fill (kept as its first stop), a pattern fill other than solid or none (kept by pattern name), a diagonal border, cell protection (`locked`, `hidden`), named cell styles (kept as their looks, names not imported), font effects (shadow, outline, condensed, extended), alignment options (shrink to fit, reading order, justified last line, quote prefix), a default font face other than Calibri 11 (the application font is used), a cell reset to the default inside a formatted row or column, and looks past 65,535. Each is one line per sheet and kind, placed at the first cell that uses the look.

Known silent losses, with the exact place to detect each:

- **Hyperlink tooltip and display text.** xlsx: `read_hyperlinks` in `src/formats/ooxml/xlsx.rs` reads `ref`, `r:id` and `location` and not `tooltip` or `display`. xls: the `HLINK` record's display and tooltip fields, read by `xls::hyperlink_target` in `src/formats/legacy/xls.rs`.
- xls is no longer in this list either: the look import in `xls_cells.rs` (the `XF`, `FONT`, `PALETTE`, `ROW`, `COLINFO`, `BLANK` and `MULBLANK` records) keeps the look of each cell and the row and column formats, and notes what it does not keep (see the xls cell-styles line under "What each noted line says"). xlsx is no longer in this list: `CellStyles` in `xlsx.rs` imports fonts, fills, borders, alignment, theme and indexed colours, and the row and column formats, and notes what it does not keep (see the xlsx cell-styles line under "What each noted line says"). ODS is no longer in this list either: `cell_look.rs` in `src/formats/odf/` imports its table-cell looks and notes what it does not keep (see the ODS cell-styles line).- **Page setup, headers and footers, margins, page breaks.** xlsx: `pageSetup`, `headerFooter`, `printOptions`, `pageMargins`, `rowBreaks`, `colBreaks` in the worksheet. xls: `PAGESETUP` (0x00A1), `HEADER` (0x0014), `FOOTER` (0x0015), `HORIZONTALPAGEBREAK` (0x001B), `VERTICALPAGEBREAK` (0x001A), read by nothing in `xls_cells.rs`.
- **Form controls (xls).** `OBJ` records whose `ftCmo` type is 0x0B to 0x14 (check boxes, option buttons, list and combo boxes). They are not drawn objects in the note's sense, and are not counted. Place: `OBJ`, `u16` at offset 4 of the first subrecord.
- **Images in cells (xlsx).** Excel's `richData` parts (the `IMAGE` function and in-cell pictures), reached from the workbook's relationships. Not counted.
- **Chart sheets (xlsx).** A chart sheet's relationship points at a `chartsheets/` part, which the reader opens as if it were a worksheet: it becomes an empty sheet, and its drawing is counted as a drawing object. Not verified on a fixture. Place: the `sheet` entry in `workbook.xml`, whose relationship target starts with `chartsheets/`.
- **Threaded comments (xlsx).** A `threadedComment` relationship. The legacy comment copy is counted instead, so the count is right and the thread (replies, resolution) is not kept.
- **Slicers, timelines, and other extension features (xlsx).** `x14:slicerList` and `x15:timelineRefs` in the worksheet `extLst`. Not counted.
- **Workbook view and window settings.** `bookViews`, sheet tab colour, zoom and gridlines (`showGridLines`). These change how the sheet looks, not what it holds, so they are not noted.
- **Print areas that are defined names are kept; the print setup around them is not** (see the page setup line above).
- **ODS page layout and print ranges.** Not checked on a fixture.
- **Rich text in ODS** is refused by name, so it is not a silent loss.

The ODS refusals are named at the level of the structure, not the feature (for example, `unsupported worksheet structure` for conditional formatting and pivot tables). The workbook is refused, so nothing is dropped, but the message does not say which feature caused it. Naming each feature in those refusals would be a small change in `src/formats/odf/workbook.rs`; it was not made here, to keep the ODS refusal text as it was.

Tests: `tests/silent_losses.rs` pins the notes of `tests/fixtures/lo/silent/silent.xlsx` and its LibreOffice `.xls` (one feature each); the frozen-pane note on `frozen.xls` and the workbook-protection note on `protected.xls`, both copies of that `.xls` with one flag set; that the plain `plain.xlsx` and `plain.xls` give none; and that the ODS reader refuses `silent.ods` rather than importing it half-way. `src/formats/ooxml/format_tests.rs` builds the workbook with the features LibreOffice does not write (extension rules, sparklines, extension validations, comments, drawings, a table and a pivot through relationships, shared and inline rich text) and pins its notes; a plain-cells workbook gives none. The fixtures and their generator, `tests/fixtures/lo/silent/build_silent.py`, are under the gitignored `tests/fixtures/lo/` and were added with `git add -f`. `silent.ods` is LibreOffice's conversion of `silent.xlsx`. `tests/xlsx_cell_styles.rs` pins the xlsx cell-style import (looks, theme and indexed colours, row and column formats, the style cap, each lossy case named above), the writer's round trip of looks, and the ADF save and reopen of a styled workbook. Its LibreOffice fixture `tests/fixtures/lo/styles/styled.xlsx` is LibreOffice's writing of this crate's own styled output; converted to HTML, the five styled cells of the fixture and of this crate's re-export have identical markup. `tests/ods_cell_styles.rs` pins the ODS cell-style import on LibreOffice's `looks.ods` (each look, the column and row runs, the sheet that is one run, and the ADF save and reopen) and `inherit.ods` (parent chains and the reset note); `plain.ods` gives no looks and no notes. These fixtures are under the gitignored `tests/fixtures/lo/styles/`, generated by `build_styles.py` and `inherit.fods`, and were added with `git add -f`. The ODS row-default run and the 65,535 cap are tested in memory (`a_row_default_is_a_run_for_the_rows_it_covers`, and `a_look_past_the_table_cap_is_the_default_with_one_note` in `cell_look.rs`).

Changed behaviour: xlsx notes now go through `ImportNotes`, so array-formula notes group per sheet and kind, as the `.xls` reader's already did. Workbook structure protection is newly noted in both formats. In `tests/array_formulas.rs` the xlsx expectation changed from two per-cell lines to the one grouped line the `.xls` expectation already had (`Arr: 2 array formulas kept as cached values; array evaluation is not modelled; first C1, last G1`). Nothing else in the existing expectations changed.
