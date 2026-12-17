# Real Word and PowerPoint documents: text fidelity

This is the first measured run of the real-file gate for DOCX and PPTX (ArtCraft
comparison P2 and P5; COMPLETION_ROADMAP Stage 4a and 4b). It records how many real
files were found on this machine, which were stored and why, what the reader
extracted from each, and what was fixed. The method follows `REAL_WORKBOOKS.md`.

## Result

| Gate (plan) | Needed | Found (distinct content) | Independent and found | Independent and matching |
| --- | --- | --- | --- | --- |
| Real DOCX, text and structure correct | 30 | 46 (51 files) | 10 | 4 |
| Real PPTX, text and slide count correct | 20 | 31 (103 files) | 1 | 0 |

**The gate is not met.** This machine has 10 independent DOCX and 1 independent PPTX
that are clearly safe to store, against 30 and 20. Every other Word or PowerPoint file
found was either a copy, a personal, proposal or sensitive file, or the project's own
test fixture (see "Corpus").

Matching, with LibreOffice as the reference (20 of 33 stored files):

- DOCX: 13 of 23 match. Independent: 4 of 10. Project fixtures: 9 of 13.
- PPTX: 7 of 10 match. Independent: 0 of 1. Project fixtures: 7 of 9.

Against the naive ZIP and XML reference, 13 of 33 match (DOCX 12 of 23, PPTX 1 of 10).

No file panicked. No file was refused on import. The 13 files that differ under
LibreOffice all differ for a reason listed in "Known differences"; none differ
for an unexplained reason. Each reason was checked against a word-level comparison
of both sides (`IRON_REAL_DUMP`).

## How the gate runs

`irondocuments-rs/tests/real_documents.rs`, ignored by default and skipped with a
message when `IRON_REAL_DOCS` is unset:

```text
IRON_REAL_DOCS=<repo>/irondocuments-rs/tests/fixtures/real \
  cargo test --test real_documents -- --ignored --nocapture
```

- Reference: LibreOffice headless (`C:\Program Files\LibreOffice\program\soffice.exe`,
  version 26.8.1.1). `soffice` is not on `PATH` (`where soffice` finds nothing), so the test
  looks at `IRON_SOFFICE`, then the default install path, then `PATH`.
- DOCX is converted to flat ODT (`--convert-to fodt`). The plain-text export was tried
  first and rejected: it drops text-box and shape text and footnotes, and repeats one
  picture caption five times.
- PPTX is converted to flat ODP (`fodp`). Only slide content is read; master-page
  placeholders (`<number>`) are excluded.
- `IRON_REAL_REF=naive` forces the fallback reference: a ZIP and XML reader written in
  the test (`w:p` and `a:p` paragraphs in slide-list order, with slide notes). It reads
  `document.xml` only, so it misses footnotes and treats `w:br` as no break.
- Both sides are split into lines. Bullet glyphs are removed from both; numbers are not,
  so an auto-numbered label is a visible difference.
- `IRON_REAL_DUMP=<dir>` writes both sides of every file, for diffing.
- Known differences are pinned per reference in `KNOWN_DIFFERENCES_LIBREOFFICE` and
  `KNOWN_DIFFERENCES_NAIVE`. A pinned file that starts to match fails the test, so its
  entry is removed with the fix. A pinned file hides any further difference in that same
  file, which is why each entry was checked by hand against the dump.

Structure checked: text lines in order, and the slide count for PPTX. Table structure,
heading levels, hidden-text handling and tracked changes are not compared as structure.

## Corpus

Searched, read-only: user profile (Documents, Downloads, Desktop, Pictures, Music,
Videos, OneDrive, `dev`), `AppData\Local\Programs` and `AppData\Roaming` (no caches),
`C:\Program Files`, `Program Files (x86)`, `ProgramData`, and the repository including
`node_modules`. Documents, Downloads and OneDrive contain no DOCX or PPTX files.

Counts are file occurrences, with copies included. "Distinct" is by SHA-256.

| Found | DOCX | PPTX | Notes |
| --- | --- | --- | --- |
| Under `dev` | 46 | 100 | 46 DOCX and 100 PPTX, from the repository, the owner's project folders and the reference trees. |
| Desktop | 2 | 3 | The DOCX has no `docProps/app.xml` (producer unverified). |
| Program Files and ProgramData | 3 | 0 | Two NVIDIA license documents and one copy. |
| Office install templates | 0 | 0 | 50 `.dotx`/`.potx` templates, not DOCX or PPTX. Not used. |
| Office install SHELLNEW | 0 | 0 | Two zero-byte placeholders (`WORD.DOCX`, `POWERPOINT.PPTX`). Not used. |
| AppData | 0 | 0 | One python-pptx library template and one Word building block. Not used. |
| LibreOffice install | 0 | 0 | None. |
| **Total** | **51 (46 distinct)** | **103 (31 distinct)** | |

Stored (33 files, in `irondocuments-rs/tests/fixtures/real/`, gitignored with the rest
of `tests/fixtures/` by the root `.gitignore`; that file was not changed):

- 10 independent DOCX and 1 independent PPTX from third-party or open-source reference
  material, chosen because the content is public documentation or a licence.
- 13 DOCX and 9 PPTX from the project's own test fixtures, authored in Word 16 or
  LibreOffice 26.8. Their content is written for tests (hidden and white-text payloads,
  a feature survey), so they are reported as a separate `fixture` group and are not
  evidence for the gate. The LibreOffice copies (`fixture-lo-*`) are re-saves of the
  Word copies (`fixture-word-*`).

Skipped, not copied:

- **Personal, proposal, sensitive or owner-unpublished, 106 occurrences** (23 DOCX, 83
  PPTX). Skipped by name, folder or provenance; their text was not read, except that
  the start of four files was checked to confirm provenance (see below):
  - 4 DOCX personal: a CV, two reference letters, a cover letter.
  - 52 PPTX school-threat briefings (3 on Desktop, 49 under `dev`). The folder and file
    names describe a school-security briefing, so they were treated as sensitive.
  - 30 PPTX and 2 DOCX in compliance, SBIR proposal and private-backup folders.
  - 4 DOCX proposal documents (CyberAcousticTransformer) and 3 DOCX concept papers
    (AWAKE proposal, two DARPA submission papers).
  - 3 DOCX owner specification (Adaptive AI-SDR protocol). Not verified as public, so
    not stored. The owner can decide.
  - 5 DOCX owner technical or unpublished work: four hardware documents (radar,
    BeagleBone, STM32) and a 27 MB manuscript. Keyword counts were taken, and the
    documents were not stored.
  - 1 PPTX owner brief (Overmatch).
  - 2 DOCX owner working notes in reference trees (a Parflow task list and a
    photosynthesis lab guide). The first 110 characters were read to decide.
- **No producer metadata, 2 occurrences**: the G1 knee-actuator teardown DOCX (Desktop,
  two identical copies). Not Word or LibreOffice by evidence.
- **Duplicates, 13 occurrences**: copies of files already stored or of one another (for
  example, 11 copies of the AirSim figures deck, of which one is stored, and a second
  FreeCAD copy).

Before storing, the start of the text (about 110 characters) was read for the DARPA
template examples, the NVIDIA R570 release notes, the FreeCAD gesture diagram and the
LANDIS-II description, to confirm provenance. The NVIDIA licence documents were checked
by metadata only. The start of the text of each project fixture was read, to screen for
personal content; the only personal item found is the owner's name in
`docProps/core.xml`, which stays local. The extracted text of every stored file was
seen during the diffs of the run.

Keyword counts (`confidential`, `proprietary`, and similar) were taken for the owner
technical files and the third-party candidates. They are not evidence on their own:
the search matched substrings, such as "nda" inside "LANDIS".

## Files stored

Path is under `irondocuments-rs/tests/fixtures/real/`. Size in bytes. LibreOffice and
naive columns are the results of the run recorded in this file.

| File | Group | Producer (`docProps/app.xml`) | Size | SHA-256 | LibreOffice | Naive |
| --- | --- | --- | --- | --- | --- | --- |
| `indep-nvidia-gameworks-license.docx` | independent | Microsoft Office Word 15 | 32266 | `42d9ba3a6a4b8370d42f5742f7212c5d5eaba7d2fda02969b5a6d59d4d93dfcf` | MATCH | MATCH |
| `indep-nvidia-frameview-sdk-license.docx` | independent | Microsoft Office Word 16 | 51260 | `7d51b06af9bd279b72981cbf66ad91b232bfee904dcac55f3315ba95c32ad5d8` | MATCH | MATCH |
| `indep-nvidia-r570-release-notes.docx` | independent | Microsoft Office Word 16 | 17564 | `3b40a72c457794adddd40e438a3738b6a978583ac9fa9f5fadd4e820d923edff` | MATCH | MATCH |
| `indep-freecad-gesture-state-machine.docx` | independent | Microsoft Office Word 16 | 29013 | `a6b7fe70f4c50e675e6158ad33fbc76a459ac7f0c59b5f9abc935e51371367f9` | MATCH | DIFFERS (N2) |
| `indep-darpa-template-blank.docx` | independent | Microsoft Office Word 16 | 342189 | `6cb37312d45c0a7671e83d885bc940a68a89fe7dc63045f99771ee8da63dcd73` | DIFFERS (K3) | DIFFERS (N3) |
| `indep-darpa-template-example.docx` | independent | Microsoft Office Word 16 | 809057 | `c8e18bf80c67201db3ac0c6face8efa943a7d79ad5411bf58ba188392abf2f9a` | DIFFERS (K3) | DIFFERS (N3) |
| `indep-landis-ii-6.0-description.docx` | independent | Microsoft Office Word 14 | 60095 | `f06d7a014bb1dd73ca0a08680c932009b2db515590416c08183d1957f8004e9c` | DIFFERS (K4, K6) | DIFFERS (N2) |
| `indep-landis-ii-6.0-user-guide.docx` | independent | Microsoft Office Word 12 | 44192 | `a5537391bdfecb90e893719f10252cba33df9883ba1fd5af2c8337e3b0016a38` | DIFFERS (K5) | DIFFERS (N4) |
| `indep-landis-ii-6.1-description.docx` | independent | Microsoft Office Word 14 | 61658 | `4b57d5ff94617c55369e487edd4d8c3ba021a6e33ce70abf40408b3d698c2d5f` | DIFFERS (K4, K5, K6) | DIFFERS (N2, K6) |
| `indep-landis-ii-6.1-user-guide.docx` | independent | Microsoft Office Word 14 | 50971 | `d46d95d5e9f5201b0b71eeda2e1a27e6454b487e40e3095e0734a2a1875b02a5` | DIFFERS (K3, K5) | DIFFERS (N3) |
| `indep-airsim-figures.pptx` | independent | Microsoft Office PowerPoint 16 | 238944 | `b32b3d5aa2f3c758c3ba457d881e30b08f3e885897b77485190f7cfe82416a59` | DIFFERS (K1) | DIFFERS (K1) |
| `fixture-word-features.docx` | fixture | Microsoft Office Word 16 | 25228 | `8adb342a47448b29714ba42310bfbc78929d99b5217d3e143143774882dbe048` | DIFFERS (K4) | DIFFERS (N2) |
| `fixture-word-invisible.docx` | fixture | Microsoft Office Word 16 | 14106 | `a10ebdb906714aba5df529384c5d5425b52bfca3f87cd3b89c85ecd5ddbb7230` | MATCH | MATCH |
| `fixture-word-report.docx` | fixture | Microsoft Office Word 16 | 14999 | `054fa3faaaa369c8244e0d1dab1f21507cb3b89478f6172d97cc9e51aca3f359` | MATCH | MATCH |
| `fixture-word-revised.docx` | fixture | Microsoft Office Word 16 | 15642 | `fa85ed65868186ffc3f37f55e39e5dd136441457cb4f9e91c57e6ef915cc5619` | MATCH | MATCH |
| `fixture-word-rich.docx` | fixture | Microsoft Office Word 16 | 15595 | `f88c504b6387c9b338a492da81ef6c8a15b3ffb7de35e909418caba8674ffac5` | MATCH | MATCH |
| `fixture-word-shaded.docx` | fixture | Microsoft Office Word 16 | 13769 | `5a5eaa57f2245d3e887a2a5a9db28aa9e630e1b20ae8a82b548c623af80a7a5c` | MATCH | MATCH |
| `fixture-word-spans.docx` | fixture | Microsoft Office Word 16 | 14717 | `aa5df6dcbb2db7e4afb06f3fa929ed45efd03b20dedb4d2013aa013560b09b14` | DIFFERS (K2) | DIFFERS (N2/K2) |
| `fixture-lo-features.docx` | fixture | LibreOffice 26.8 | 16841 | `551a0e1cf76aa81aaea8ecbd4b1c3f47ed528334834af6c58f2ed76a088f4ad5` | DIFFERS (K4) | DIFFERS (N2) |
| `fixture-lo-invisible.docx` | fixture | LibreOffice 26.8 | 10842 | `978d141513400fcf824e45c8ae11547b3018a84adcdf9c8a29f93f330f92dd45` | MATCH | MATCH |
| `fixture-lo-report.docx` | fixture | LibreOffice 26.8 | 11001 | `43b7771eec6bd3c0ade8cba8e5c9db3ff71122640b5b84cc55ad673b0cc0947e` | MATCH | MATCH |
| `fixture-lo-revised.docx` | fixture | LibreOffice 26.8 | 11001 | `fb0e15d56da91fd5f66a41a3329668f5f2fbaf309ae061d7be98af751697d015` | MATCH | MATCH |
| `fixture-lo-rich.docx` | fixture | LibreOffice 26.8 | 11587 | `aa88e8c8a51d013abec1a9274797c3ba31fd9ddc35771a0cad6e7cc9fd7d7a59` | MATCH | MATCH |
| `fixture-lo-spans.docx` | fixture | LibreOffice 26.8 | 11061 | `0de176b5ffb9a365665f2343bcec25e4548c5d72d72d9fcc9cc0a2f8d5b6edfb` | DIFFERS (K2) | DIFFERS (N2/K2) |
| `fixture-word-deck.pptx` | fixture | Microsoft Office PowerPoint 16 | 42130 | `f0f4bfcd8e6989fd557abf0c8ed51d2fd7d915ee9c55fb5b20474fce4dd3cec3` | MATCH | DIFFERS (N1) |
| `fixture-word-hidden.pptx` | fixture | Microsoft Office PowerPoint 16 | 35731 | `8b62375ebbd142e1e94b9a867bd3e1832477c6c8ef063353f7bb2bf2ae3b8f72` | MATCH | MATCH |
| `fixture-word-slides.pptx` | fixture | Microsoft Office PowerPoint 16 | 37577 | `8859103022a76e8dfef1d9e136e38f4b0cdced082a75bac64f9cdd50f0654d31` | DIFFERS (K1) | DIFFERS (K1) |
| `fixture-word-spread.pptx` | fixture | Microsoft Office PowerPoint 16 | 43943 | `3ee3c3de30033c4a0949f674d18e38bb3de2985cc5902e1c1279edd23176190a` | MATCH | DIFFERS (N1) |
| `fixture-word-talk.pptx` | fixture | Microsoft Office PowerPoint 16 | 44498 | `63ec44c5c36bf3f8af919d7a92c080fa1fbc69ac87e885819b553ffc21bcba94` | MATCH | DIFFERS (N1) |
| `fixture-lo-deck.pptx` | fixture | LibreOffice 26.8 | 35876 | `cfdfde6d7dadddff1c492cc2430e0a181661587663441fe012d4ba3fff88ad2a` | MATCH | DIFFERS (N1) |
| `fixture-lo-slides.pptx` | fixture | LibreOffice 26.8 | 31323 | `80f018824ad44e368e95ab09cea5cb7b3ce7ab81f946edc1f0cfb101d58bbe05` | DIFFERS (K1) | DIFFERS (K1) |
| `fixture-lo-spread.pptx` | fixture | LibreOffice 26.8 | 40118 | `86d11333975d285c19273a8c3ae0181958768c5c7bebb95e518413b6468e9e8b` | MATCH | DIFFERS (N1) |
| `fixture-lo-talk.pptx` | fixture | LibreOffice 26.8 | 39825 | `5272ed4f1a74e17897638a73f49954f962cf9c90ac13347636c39e52ae999e25` | MATCH | DIFFERS (N1) |

## Known differences

Each code is pinned in the test with the files it covers. "Reader" means the difference
is the reader's choice, which the owner should confirm. "Reference" means the other
side is wrong or weaker.

- **K1 (reader, a decision for the owner).** A picture's alt text is read as text when
  the picture has no caption (`src/doc.rs`, `Block::Figure`). The alt text is the
  author's description, not displayed text. Affects `fixture-word-slides.pptx`,
  `fixture-lo-slides.pptx`, `indep-airsim-figures.pptx` (alt text such as "Image result
  for rc controller taranis"). Options: keep it and say so in the output, or exclude it
  from `extract_text` and keep it in `Figure` metadata.
- **K2 (reader).** A table cell that holds a nested table is flattened onto one line,
  with cell text joined by spaces (`src/doc.rs`, table text). "Inner Y" and the paragraph
  after the nested table read as "Inner Y 17%". Affects `fixture-word-spans.docx` and
  `fixture-lo-spans.docx`. Words are not lost; the boundary is.
- **K3 (reader, a representation choice).** A `w:br` line break is read as a space
  (`(REQUIRED) Maximum Size`), where LibreOffice writes a new line. Same words in the
  same order. Affects `indep-darpa-template-blank.docx`, `indep-darpa-template-example.docx`,
  `indep-landis-ii-6.1-user-guide.docx`.
- **K4 (reader, reading order of floating content).** Text boxes and shapes are read in
  the reader's own order, LibreOffice in anchor order. Same words. Affects
  `fixture-word-features.docx`, `fixture-lo-features.docx`,
  `indep-landis-ii-6.0-description.docx`, `indep-landis-ii-6.1-description.docx`.
- **K5 (reference).** `SAVEDATE` is a field whose cached value is what the producer
  stored. LibreOffice recomputes it on load and shows a different date (July 19 against
  the cached July 18). The reader reads the cached value, which is correct for the file.
  Affects `indep-landis-ii-6.0-user-guide.docx`, `indep-landis-ii-6.1-description.docx`,
  `indep-landis-ii-6.1-user-guide.docx`.
- **K6 (reference).** LibreOffice's text export joins the text of table cells in a text
  frame without a separator ("ClassSpecies"). The reader keeps them apart. Affects both
  LANDIS-II description files.
- **N1 (naive reference).** The naive reader reads the cached text of a slide-number
  field ("2") from the slide. The reader and LibreOffice do not.
- **N2 (naive reference).** Footnotes and endnotes are not read, text boxes are read in
  XML order, and shapes in `mc:Choice` and `mc:Fallback` are both read.
- **N3 (naive reference).** `w:br` is not treated as a break.
- **N4 (naive reference).** `w:sym` is not read.

## Reader defects

Fixed in this pass:

1. **Trailing space in a run was trimmed, welding words together.** Word writes
   `<w:t>1.1 License. </w:t>` with no `xml:space="preserve"` and displays the space; the
   reader trimmed it, so "License." read as "License.Subject" 57 times in
   `indep-nvidia-gameworks-license.docx`. Fixed in `src/formats/ooxml/docx.rs`: run text
   is no longer trimmed. Test: `docx_keeps_a_trailing_space_written_without_xml_space`.
2. **Symbol-font characters were dropped.** `<w:sym w:char="F034"/>` (a Wingdings arrow)
   was ignored, so "Programs ➝ MS-DOS" lost its arrow in 8 places in
   `indep-landis-ii-6.0-user-guide.docx`. Fixed in `docx.rs`: the character is kept as
   its code point, as LibreOffice keeps it. Test: `docx_keeps_a_symbol_font_character_as_its_code`.
3. **A PPTX picture's shape name was used as its alt text when `descr` was absent**
   (`src/formats/ooxml/pptx.rs`). The name ("Picture 5", or a file name) was then read
   as figure text. Fixed: only `descr` is used. Found by reading the code; no file in
   this corpus exercises the name fallback, and no test was added for it.
4. **Grouped DOCX text boxes reversed their sibling order.** `read_nested_blocks`
   drained `self.deferred` without saving/restoring outer deferred blocks, so each
   subsequent `<w:txbxContent>` inside a grouped `<w:drawing>` pulled earlier sibling
   shapes behind itself (`indep-freecad-gesture-state-machine.docx`). Fixed in
   `src/formats/ooxml/docx.rs` by saving/restoring `self.deferred` in nested block
   readers (`indep-freecad-gesture-state-machine.docx` now matches LibreOffice 14/14
   lines; regression test `docx_preserves_grouped_textbox_order_and_links_framed_captions`).

Found, not fixed (for the owner to decide, with the owner's files):

4. **Auto-numbered labels are not produced.** Heading and list numbers such as
   "1 Introduction", "1.1 Grant" and "1. First step" are not in the reader's text, but
   LibreOffice's text export shows them. Affects `indep-landis-ii-6.0-description.docx`,
   `indep-nvidia-frameview-sdk-license.docx`, `fixture-word-rich.docx`. The current gate
   does not measure this: the flat-ODT reference does not write labels. The labels were
   seen with the earlier plain-text reference. Whether labels belong in extracted text
   is a decision.
5. K1 to K4 above, each a reader choice.

## What is not covered

- The gate reads text lines and PPTX slide counts. It does not check table structure,
  heading levels, hidden text, tracked-change accept or reject, comments, headers and
  footers, or footnote placement (footnotes are appended after the body by policy).
- Only 1 independent PPTX was found, so the PPTX result says little about PPTX in general.
- The pinned lists hide any further difference in the same file. Each entry was checked
  against a word-level comparison, but a later change to a pinned file would not be caught
  until the entry is removed.
- The naive reference is weaker than LibreOffice and was run only to show what a
  reader without LibreOffice would see.
- Not opened: any file in the skipped categories, and the 50 Office templates.

## What is needed to meet the gate

- At least 20 more independent DOCX and 19 more independent PPTX. The machine has no
  more clearly safe ones. Most of the Word and PowerPoint files here are the owner's own
  work, which the skip rules exclude; if the owner clears a folder, point `IRON_REAL_DOCS`
  at a copy of it. Public Word and PowerPoint samples would also serve, but nothing was
  downloaded for this run.
- A decision on K1 (alt text) and K2 (nested table text) before the gate counts a result
  as a match.
- A decision on auto-numbered labels (item 4).

## Totals

33 stored files: 23 DOCX (10 independent, 13 fixture), 10 PPTX (1 independent, 9 fixture).
LibreOffice: 20 match, 13 differ (all in the pinned list), 0 unexpected, 0 panics, 0 refusals.
Naive: 13 match, 20 differ (all in the pinned naive list).
Skipped: 106 sensitive or personal occurrences, 2 without producer metadata, 13 duplicates.
