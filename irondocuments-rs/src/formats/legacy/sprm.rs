// SPDX-License-Identifier: AGPL-3.0-or-later
//
// Derived from anydoc (https://github.com/firecrawl/anydoc), MIT licensed,
// Copyright (c) 2026 Sideguide Technologies Inc. See LICENSE-MIT-anydoc.txt.
//
//! Sprm (single property modifier) walking and application, per [MS-DOC].
//!
//! A `.doc` does not store formatting as properties on runs; it stores *deltas*
//! — grpprls, which are byte strings of sprms — that are applied in a defined
//! order over the style chain. Getting that order wrong is what makes a naive
//! reader emit documents that are entirely bold or entirely plain.
//!
//! The subtlety is toggles. `sprmCFBold` does not mean "bold"; its operand
//! selects among *off*, *on*, *whatever the style says*, and *the opposite of
//! what the style says*. Resolving the last two needs the style chain's value
//! as a base, which is why every application here takes one.

use crate::container::ole::{u16_at, u32_at};

/// Length of an sprm's operand, from its `spra` field (the top three bits).
///
/// Two sprms carry variable-length operands whose size is a prefix of the
/// operand itself; `sprmTDefTable` uses a two-byte prefix, everything else in
/// that class uses one byte.
fn operand_len(sprm: u16, operand: &[u8]) -> usize {
    match sprm >> 13 {
        0 | 1 => 1,
        2 | 4 | 5 => 2,
        3 => 4,
        7 => 3,
        _ => {
            if sprm == 0xD608 {
                u16_at(operand, 0).map(|len| len as usize + 1).unwrap_or(0)
            } else {
                operand.first().map(|&len| len as usize + 1).unwrap_or(0)
            }
        }
    }
}

/// Walk a grpprl, calling `visit` with each sprm and its operand.
pub fn walk(grpprl: &[u8], mut visit: impl FnMut(u16, &[u8])) {
    let mut pos = 0usize;
    while pos + 2 <= grpprl.len() {
        let sprm = u16::from_le_bytes([grpprl[pos], grpprl[pos + 1]]);
        pos += 2;
        let len = operand_len(sprm, &grpprl[pos..]);
        let Some(operand) = grpprl.get(pos..).and_then(|rest| rest.get(..len)) else {
            break;
        };
        visit(sprm, operand);
        pos += len;
    }
}

/// Resolve a toggle operand against the style chain's value.
///
/// `0x80` means "inherit" and `0x81` means "invert" — the two cases that make a
/// character sprm meaningless without knowing what the style already said.
fn toggle(operand: &[u8], base: bool) -> Option<bool> {
    match operand.first() {
        Some(0) => Some(false),
        Some(1) => Some(true),
        Some(0x80) => Some(base),
        Some(0x81) => Some(!base),
        _ => None,
    }
}

/// Character formatting a CHPX contributes.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CharProps {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub underline: bool,
    /// `sprmCFVanish`: hidden text — present in the file, painted nowhere.
    pub hidden: bool,
    /// Half-points, as everywhere in Word's binary format.
    pub half_points: Option<u16>,
    /// Text colour, where the run states one. `None` is Word's "automatic",
    /// which is the reader's default rather than a colour the document names.
    pub color: Option<[u8; 3]>,
    /// Character shading or highlight background (`sprmCShd`, `sprmCShd80`,
    /// `sprmCHighlight`), where the run states one.
    pub background: Option<[u8; 3]>,
    /// `sprmCFRMarkDel`: struck out by a tracked change. Such text is still in
    /// the file, and showing it presents wording the author removed as though
    /// it stood.
    pub deleted: bool,
    /// `sprmCPicLocation`: where in the `Data` stream this character's
    /// picture is. Set only on the 0x01 that stands in for the picture.
    pub picture: Option<u32>,
    /// `sprmCIss`: raised or lowered off the baseline. Not decoration -- it is
    /// what tells `H2O` from `H<sub>2</sub>O` and `m2` from `m<sup>2</sup>`.
    pub superscript: bool,
    pub subscript: bool,
}

/// The sixteen colours `sprmCIco` indexes, with "automatic" at zero.
const ICO_PALETTE: [[u8; 3]; 16] = [
    [0x00, 0x00, 0x00], // black
    [0x00, 0x00, 0xFF], // blue
    [0x00, 0xFF, 0xFF], // cyan
    [0x00, 0xFF, 0x00], // green
    [0xFF, 0x00, 0xFF], // magenta
    [0xFF, 0x00, 0x00], // red
    [0xFF, 0xFF, 0x00], // yellow
    [0xFF, 0xFF, 0xFF], // white
    [0x00, 0x00, 0x80], // dark blue
    [0x00, 0x80, 0x80], // dark cyan
    [0x00, 0x80, 0x00], // dark green
    [0x80, 0x00, 0x80], // dark magenta
    [0x80, 0x00, 0x00], // dark red
    [0x80, 0x80, 0x00], // dark yellow
    [0x80, 0x80, 0x80], // dark grey
    [0xC0, 0xC0, 0xC0], // light grey
];

/// The `sprmCIstd` character-style reference in a CHPX, if any.
pub fn chpx_istd(grpprl: &[u8]) -> Option<u16> {
    let mut istd = None;
    walk(grpprl, |sprm, operand| {
        if sprm == 0x4A30 {
            istd = u16_at(operand, 0);
        }
    });
    istd
}

/// Decode a 10-byte `[MS-DOC]` `Shd` structure (`cvFore[4]`, `cvBack[4]`, `ipat[2]`).
///
/// Returns `None` if `bytes` is shorter than 10 bytes, `Some(None)` if the
/// shading is explicitly cleared (`ipatNil` / automatic), or `Some(Some(rgb))`
/// for an explicit fill colour.
pub fn parse_shd10(bytes: &[u8]) -> Option<Option<[u8; 3]>> {
    if bytes.len() < 10 {
        return None;
    }
    let ipat = u16::from_le_bytes([bytes[8], bytes[9]]);
    if ipat == 0xFFFF {
        return Some(None);
    }
    let fore = (bytes[3] == 0).then_some([bytes[0], bytes[1], bytes[2]]);
    let back = (bytes[7] == 0).then_some([bytes[4], bytes[5], bytes[6]]);
    Some(match ipat {
        0 => back,
        1 => fore.or(back),
        _ => back.or(fore),
    })
}

/// Decode a legacy 2-byte `[MS-DOC]` `Shd80` word (`icoFore:5`, `icoBack:5`, `ipat:6`).
pub fn parse_shd80(word: u16) -> Option<[u8; 3]> {
    let ico_fore = (word & 0x1F) as usize;
    let ico_back = ((word >> 5) & 0x1F) as usize;
    let ipat = (word >> 10) & 0x3F;
    if ipat == 0x3F {
        return None;
    }
    let fore = ico_fore
        .checked_sub(1)
        .and_then(|i| ICO_PALETTE.get(i).copied());
    let back = ico_back
        .checked_sub(1)
        .and_then(|i| ICO_PALETTE.get(i).copied());
    match ipat {
        0 => back,
        1 => fore.or(back),
        _ => back.or(fore),
    }
}

/// Apply a CHPX over `current`, resolving toggles against `style_base`.
pub fn apply_chpx(grpprl: &[u8], current: CharProps, style_base: CharProps) -> CharProps {
    let mut props = current;
    // Word states a colour twice, exactly and as a palette index. Whichever
    // order they arrive in, the exact one is the answer.
    let mut saw_exact_color = false;
    let mut saw_exact_bg = false;
    walk(grpprl, |sprm, operand| match sprm {
        // The toggle sprms: bold, italic, strikethrough, hidden.
        0x0835 => {
            if let Some(value) = toggle(operand, style_base.bold) {
                props.bold = value;
            }
        }
        0x0836 => {
            if let Some(value) = toggle(operand, style_base.italic) {
                props.italic = value;
            }
        }
        0x0837 => {
            if let Some(value) = toggle(operand, style_base.strike) {
                props.strike = value;
            }
        }
        // sprmCFVanish — Word's hidden text, and the reason this format needs
        // the same injection scan the others get. Note 0x083C, not 0x083A:
        // the neighbouring codes are small-caps and all-caps, and picking the
        // wrong one silently reports every document as clean.
        0x083C => {
            if let Some(value) = toggle(operand, style_base.hidden) {
                props.hidden = value;
            }
        }
        // sprmCFRMarkDel: the run is a tracked deletion.
        0x0800 => {
            if let Some(value) = toggle(operand, style_base.deleted) {
                props.deleted = value;
            }
        }
        // sprmCPicLocation: an offset into the `Data` stream, where the
        // picture's header and its bytes are. The character itself is a 0x01
        // standing in for the picture, and carries nothing else about it.
        0x6A03 => props.picture = crate::container::ole::u32_at(operand, 0),
        // sprmCIss: 1 raises the run off the baseline and 2 lowers it, which
        // is what both producers write for a superscript and a subscript.
        0x2A48 => {
            let kind = operand.first().copied().unwrap_or(0);
            props.superscript = kind == 1;
            props.subscript = kind == 2;
        }
        // sprmCKul: underline kind, where 0 means none.
        0x2A3E => {
            props.underline = operand.first().is_some_and(|&kind| kind != 0);
        }
        // sprmCHps: font size in half-points.
        0x4A43 => props.half_points = u16_at(operand, 0),
        // sprmCCv: an exact colour, as red, green, blue and an "automatic"
        // flag. Word writes this alongside the palette index below, and it is
        // the more precise of the two, so it wins where both appear.
        0x6870 => {
            props.color = match operand {
                [red, green, blue, auto, ..] if *auto == 0 => Some([*red, *green, *blue]),
                _ => None,
            };
            saw_exact_color = true;
        }
        // sprmCIco: an index into Word's fixed palette, zero being automatic.
        0x2A42 if !saw_exact_color => {
            props.color = operand
                .first()
                .and_then(|index| ICO_PALETTE.get((*index as usize).checked_sub(1)?))
                .copied();
        }
        // sprmCShd: 10-byte exact character shading (1-byte length prefix + Shd).
        0xCA71 => {
            if let Some(payload) = operand.get(1..)
                && let Some(bg) = parse_shd10(payload)
            {
                props.background = bg;
                saw_exact_bg = true;
            }
        }
        // sprmCShd80: legacy 2-byte character shading.
        0x4866 if !saw_exact_bg => {
            if let Some(word) = u16_at(operand, 0) {
                props.background = parse_shd80(word);
            }
        }
        // sprmCHighlight: text highlight colour index (paints over character shading).
        0x2A0C => {
            if let Some(&ico) = operand.first()
                && let Some(rgb) = (ico as usize)
                    .checked_sub(1)
                    .and_then(|index| ICO_PALETTE.get(index).copied())
            {
                props.background = Some(rgb);
                saw_exact_bg = true;
            }
        }
        _ => {}
    });
    props
}

/// Apply a CHPX as a style *definition* layer: the parent's value is the base
/// its toggles resolve against.
pub fn apply_style_chpx(grpprl: &[u8], parent: CharProps) -> CharProps {
    apply_chpx(grpprl, parent, parent)
}

/// One row's table properties, from `sprmTDefTable` and its companions in the
/// row-terminating paragraph's PAPX.
#[derive(Debug, Clone, Default)]
pub struct Tap {
    /// Cell boundary positions in twips, one more than the cell count.
    pub boundaries: Vec<i16>,
    pub cells: Vec<TapCell>,
    /// Per-cell background fill colours from `sprmTDefTableShd*` / `sprmTSetShd`.
    pub cell_bgs: Vec<Option<[u8; 3]>>,
    /// Tracks whether `cell_bgs[i]` came from a 10-byte exact `Shd` rather than `Shd80`.
    pub cell_bgs_exact: Vec<bool>,
    /// Row/table-wide default shading (`sprmTTableShd` / `sprmTSetShd80`).
    pub table_bg: Option<[u8; 3]>,
    pub table_bg_exact: bool,
    /// `sprmTTableHeader`: this row repeats as a header row.
    pub header: bool,
}

/// Merge flags of one cell.
#[derive(Debug, Clone, Copy, Default)]
pub struct TapCell {
    pub horz_first: bool,
    pub horz_cont: bool,
    pub vert_restart: bool,
    pub vert_cont: bool,
}

/// Paragraph properties a PAPX (or a style's paragraph UPX) contributes.
///
/// Every field is optional because a grpprl is a delta: absent means "inherit",
/// which is not the same as "false".
#[derive(Debug, Clone, Default)]
pub struct PapProps {
    pub in_table: Option<bool>,
    /// This paragraph mark terminates a table row.
    pub ttp: Option<bool>,
    pub outline: Option<Option<u8>>,
    /// List format override index; 0 means unnumbered.
    pub ilfo: Option<u16>,
    pub ilvl: Option<u8>,
    /// Table nesting depth; 1 is a regular table.
    pub itap: Option<i32>,
    pub inner_cell: Option<bool>,
    pub inner_ttp: Option<bool>,
    pub justify: Option<u8>,
    /// Paragraph shading (`sprmPShd` / `sprmPShd80`): `Some(None)` explicitly
    /// clears an inherited style fill; `None` inherits.
    pub background: Option<Option<[u8; 3]>>,
    pub tap: Option<Tap>,
}

impl PapProps {
    /// Overlay `over` onto `self`, with `over` winning where it states a value.
    pub fn merge(self, over: PapProps) -> PapProps {
        PapProps {
            in_table: over.in_table.or(self.in_table),
            ttp: over.ttp.or(self.ttp),
            outline: over.outline.or(self.outline),
            ilfo: over.ilfo.or(self.ilfo),
            ilvl: over.ilvl.or(self.ilvl),
            itap: over.itap.or(self.itap),
            inner_cell: over.inner_cell.or(self.inner_cell),
            inner_ttp: over.inner_ttp.or(self.inner_ttp),
            justify: over.justify.or(self.justify),
            background: over.background.or(self.background),
            tap: over.tap.or(self.tap),
        }
    }
}

fn set_tap_cell_bg(tap: &mut Tap, index: usize, color: Option<[u8; 3]>, exact: bool) {
    if index >= 64 {
        return;
    }
    if tap.cell_bgs.len() <= index {
        tap.cell_bgs.resize(index + 1, None);
        tap.cell_bgs_exact.resize(index + 1, false);
    }
    if exact || !tap.cell_bgs_exact[index] {
        tap.cell_bgs[index] = color;
        tap.cell_bgs_exact[index] |= exact;
    }
}

/// Apply a paragraph grpprl into `props`.
///
/// `data` is the `Data` stream, needed only for `sprmPHugePapx`, which stores
/// its real grpprl there when it will not fit in an FKP page.
pub fn apply_pap(grpprl: &[u8], data: &[u8], props: &mut PapProps) {
    let mut saw_exact_para_bg = false;
    walk(grpprl, |sprm, operand| match sprm {
        0x2416 => props.in_table = Some(operand.first().is_some_and(|&v| v != 0)),
        0x2417 => props.ttp = Some(operand.first().is_some_and(|&v| v != 0)),
        // sprmPHugePapx: an indirection into the Data stream.
        0x6646 => {
            if let Some(offset) = u32_at(operand, 0).map(|v| v as usize)
                && let Some(len) = u16_at(data, offset).map(|v| v as usize)
                && let Some(huge) = data
                    .get(offset..)
                    .and_then(|rest| rest.get(2..))
                    .and_then(|rest| rest.get(..len))
            {
                apply_pap(huge, &[], props);
            }
        }
        // sprmPOutLvl: 0-8 are heading levels 1-9; 9 means body text.
        0x2640 => {
            if let Some(&value) = operand.first() {
                props.outline = Some(if value < 9 { Some(value + 1) } else { None });
            }
        }
        0x260A => props.ilvl = operand.first().copied(),
        0x460B => props.ilfo = u16_at(operand, 0),
        // sprmPJc / sprmPJc80: paragraph justification.
        0x2403 | 0x2461 => props.justify = operand.first().copied(),
        // Table nesting depth: absolute, then relative.
        0x6649 => props.itap = u32_at(operand, 0).map(|v| v as i32),
        0x664A => {
            if let Some(delta) = u32_at(operand, 0).map(|v| v as i32) {
                props.itap = Some(props.itap.unwrap_or(0).saturating_add(delta));
            }
        }
        0x244B => props.inner_cell = Some(operand.first().is_some_and(|&v| v != 0)),
        0x244C => props.inner_ttp = Some(operand.first().is_some_and(|&v| v != 0)),
        // sprmTDefTable: the row's cell boundaries and merge flags.
        0xD608 => {
            if let Some(tap) = parse_tdef_table(operand) {
                let prev = props.tap.take().unwrap_or_default();
                props.tap = Some(Tap {
                    header: prev.header,
                    cell_bgs: prev.cell_bgs,
                    cell_bgs_exact: prev.cell_bgs_exact,
                    table_bg: prev.table_bg,
                    table_bg_exact: prev.table_bg_exact,
                    ..tap
                });
            }
        }
        // sprmPShd: 10-byte exact paragraph shading.
        0xC64D => {
            if let Some(payload) = operand.get(1..)
                && let Some(bg) = parse_shd10(payload)
            {
                props.background = Some(bg);
                saw_exact_para_bg = true;
            }
        }
        // sprmPShd80: legacy 2-byte paragraph shading.
        0x442D if !saw_exact_para_bg => {
            if let Some(word) = u16_at(operand, 0) {
                props.background = Some(parse_shd80(word));
            }
        }
        // sprmTDefTableShd / 2nd / 3rd and Raw equivalents: array of 10-byte Shd per cell.
        0xD612 | 0xD616 | 0xD60C | 0xD670 | 0xD671 | 0xD672 => {
            let base = match sprm {
                0xD616 | 0xD671 => 22,
                0xD60C | 0xD672 => 44,
                _ => 0,
            };
            let is_raw = matches!(sprm, 0xD670..=0xD672);
            if let Some(payload) = operand.get(1..) {
                let tap = props.tap.get_or_insert_with(Tap::default);
                for (i, chunk) in payload.as_chunks::<10>().0.iter().enumerate() {
                    if let Some(bg) = parse_shd10(chunk) {
                        let idx = base + i;
                        if !is_raw || tap.cell_bgs.get(idx).copied().flatten().is_none() {
                            set_tap_cell_bg(tap, idx, bg, true);
                        }
                    }
                }
            }
        }
        // sprmTDefTableShd80: legacy array of 2-byte Shd80 per cell.
        0xD609 => {
            if let Some(payload) = operand.get(1..) {
                let tap = props.tap.get_or_insert_with(Tap::default);
                for (i, chunk) in payload.as_chunks::<2>().0.iter().enumerate() {
                    let word = u16::from_le_bytes(*chunk);
                    set_tap_cell_bg(tap, i, parse_shd80(word), false);
                }
            }
        }
        // sprmTSetShd / sprmTSetShdOdd: CellRangeShd ([itcFirst, itcLim, Shd[10]]).
        0xD620 | 0xD621 => {
            if let Some(payload) = operand.get(1..)
                && payload.len() >= 12
                && let Some(bg) = parse_shd10(&payload[2..12])
            {
                let first = payload[0] as usize;
                let lim = (payload[1] as usize).min(64);
                let tap = props.tap.get_or_insert_with(Tap::default);
                for idx in first..lim {
                    set_tap_cell_bg(tap, idx, bg, true);
                }
            }
        }
        // sprmTTableShd: whole-table 10-byte default shading.
        0xD660 => {
            if let Some(payload) = operand.get(1..)
                && let Some(bg) = parse_shd10(payload)
            {
                let tap = props.tap.get_or_insert_with(Tap::default);
                tap.table_bg = bg;
                tap.table_bg_exact = true;
            }
        }
        // sprmTSetShd80 / sprmTSetShdOdd80: legacy 2-byte row/table default shading.
        0x5622 | 0x5623 => {
            if let Some(word) = u16_at(operand, 0) {
                let tap = props.tap.get_or_insert_with(Tap::default);
                if !tap.table_bg_exact {
                    tap.table_bg = parse_shd80(word);
                }
            }
        }
        0x3404 => {
            let on = operand.first().is_some_and(|&v| v != 0);
            match &mut props.tap {
                Some(tap) => tap.header = on,
                None if on => {
                    props.tap = Some(Tap {
                        header: true,
                        ..Tap::default()
                    })
                }
                None => {}
            }
        }
        // sprmTVertMerge: one cell's vertical-merge state.
        0xD62B => {
            if let (Some(&index), Some(&flag)) = (operand.get(1), operand.get(2))
                && let Some(tap) = &mut props.tap
                && let Some(cell) = tap.cells.get_mut(index as usize)
            {
                cell.vert_cont = flag == 0x01;
                cell.vert_restart = flag == 0x03;
            }
        }
        _ => {}
    });
}

/// Parse a `TDefTableOperand`: column count, boundary positions, then the TC80
/// records — of which there may be fewer than there are columns.
fn parse_tdef_table(operand: &[u8]) -> Option<Tap> {
    const TC80_SIZE: usize = 20;
    let columns = *operand.get(2)? as usize;
    // Word's own limit; a larger value means the operand is corrupt.
    if columns > 63 {
        return None;
    }

    let mut boundaries = Vec::with_capacity(columns + 1);
    for index in 0..=columns {
        boundaries.push(crate::container::ole::i16_at(operand, 3 + index * 2)?);
    }

    let mut cells = vec![TapCell::default(); columns];
    let base = 3 + (columns + 1) * 2;
    for (index, cell) in cells.iter_mut().enumerate() {
        let Some(flags) = u16_at(operand, base + index * TC80_SIZE) else {
            break; // Fewer TC80 records than columns: the defaults stand.
        };
        let horizontal = flags & 0x3;
        cell.horz_cont = horizontal == 1;
        cell.horz_first = horizontal >= 2;
        let vertical = (flags >> 5) & 0x3;
        cell.vert_cont = vertical == 1;
        cell.vert_restart = vertical == 3;
    }
    Some(Tap {
        boundaries,
        cells,
        cell_bgs: Vec::new(),
        cell_bgs_exact: Vec::new(),
        table_bg: None,
        table_bg_exact: false,
        header: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a grpprl from `(sprm, operand)` pairs.
    fn grpprl(entries: &[(u16, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        for (sprm, operand) in entries {
            out.extend_from_slice(&sprm.to_le_bytes());
            out.extend_from_slice(operand);
        }
        out
    }

    /// Word states a run's colour twice, and the exact one is the answer.
    ///
    /// Both appear in a document Word wrote: `sprmCCv` with the literal bytes
    /// and `sprmCIco` with an index into a fixed palette. Neither was read, so
    /// the .doc of a document whose .docx and .odt both reported white text
    /// reported no colour at all.
    #[test]
    fn reads_a_runs_colour_from_either_sprm() {
        // The pair Word writes for white text, which is how this was found.
        let both = apply_chpx(
            &grpprl(&[(0x6870, &[0xFF, 0xFF, 0xFF, 0x00]), (0x2A42, &[8])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert_eq!(both.color, Some([0xFF, 0xFF, 0xFF]));

        // The index alone, where that is all a producer writes.
        let index = apply_chpx(
            &grpprl(&[(0x2A42, &[6])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert_eq!(index.color, Some([0xFF, 0x00, 0x00]), "index 6 is red");

        // The exact value wins whichever order they arrive in.
        let reversed = apply_chpx(
            &grpprl(&[(0x2A42, &[1]), (0x6870, &[0x2F, 0x54, 0x96, 0x00])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert_eq!(reversed.color, Some([0x2F, 0x54, 0x96]));
    }

    #[test]
    fn reads_character_paragraph_and_cell_shading_sprms() {
        // 10-byte SHD: cvFore=auto (0,0,0,0xFF), cvBack=#008000, ipat=0 (clear/back).
        let green_shd = [0x00, 0x00, 0x00, 0xFF, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00];
        // 10-byte SHD with ipat=1 (solid foreground): cvFore=#112233, cvBack=auto.
        let solid_fore_shd = [0x11, 0x22, 0x33, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x01, 0x00];
        // 10-byte SHD with ipat=0xFFFF (ipatNil -> explicitly cleared).
        let nil_shd = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF];

        // Character shading: exact sprmCShd beats legacy sprmCShd80.
        let mut c_shd = vec![10u8];
        c_shd.extend_from_slice(&green_shd);
        let chp = apply_chpx(
            &grpprl(&[(0x4866, &0x0100u16.to_le_bytes()), (0xCA71, &c_shd)]),
            CharProps::default(),
            CharProps::default(),
        );
        assert_eq!(chp.background, Some([0x00, 0x80, 0x00]));

        // Highlight overrides character shading.
        let hl = apply_chpx(
            &grpprl(&[(0xCA71, &c_shd), (0x2A0C, &[7])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert_eq!(hl.background, Some([0xFF, 0xFF, 0x00]), "index 7 is yellow");

        // Paragraph shading: sprmPShd with ipat=1 reads cvFore, and ipatNil clears it.
        let mut p_shd = vec![10u8];
        p_shd.extend_from_slice(&solid_fore_shd);
        let mut pap = PapProps::default();
        apply_pap(&grpprl(&[(0xC64D, &p_shd)]), &[], &mut pap);
        assert_eq!(pap.background, Some(Some([0x11, 0x22, 0x33])));

        let mut p_nil = vec![10u8];
        p_nil.extend_from_slice(&nil_shd);
        let mut delta = PapProps::default();
        apply_pap(&grpprl(&[(0xC64D, &p_nil)]), &[], &mut delta);
        let merged = pap.merge(delta);
        assert_eq!(merged.background, Some(None));

        // Table cell shading: sprmTDefTableShd (2 cells) overrides sprmTDefTableShd80.
        let mut t_shd = vec![20u8];
        t_shd.extend_from_slice(&green_shd);
        t_shd.extend_from_slice(&solid_fore_shd);
        let mut t_pap = PapProps::default();
        apply_pap(
            &grpprl(&[(0xD609, &[4, 0x00, 0x01, 0x00, 0x01]), (0xD612, &t_shd)]),
            &[],
            &mut t_pap,
        );
        let tap = t_pap.tap.expect("tap");
        assert_eq!(
            tap.cell_bgs,
            vec![Some([0x00, 0x80, 0x00]), Some([0x11, 0x22, 0x33])]
        );
    }

    /// "Automatic" is the reader's default, not a colour the document names.
    #[test]
    fn an_automatic_colour_is_no_colour() {
        let auto_flag = apply_chpx(
            &grpprl(&[(0x6870, &[0xFF, 0x00, 0x00, 0x01])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert_eq!(auto_flag.color, None);

        let index_zero = apply_chpx(
            &grpprl(&[(0x2A42, &[0])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert_eq!(index_zero.color, None);
    }

    /// Text struck out by a tracked change is still in the file.
    ///
    /// Showing it presents wording the author removed as though it stood: a
    /// document whose .docx and .odt read "The revisedys here." read "The
    /// revisedoriginal wording stays here." as .doc and .rtf.
    #[test]
    fn reads_the_tracked_deletion_mark() {
        let marked = apply_chpx(
            &grpprl(&[(0x0800, &[1])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert!(marked.deleted);

        let plain = apply_chpx(&grpprl(&[]), CharProps::default(), CharProps::default());
        assert!(!plain.deleted);

        // It is a toggle, so it inverts what the style already said.
        let base = CharProps {
            deleted: true,
            ..CharProps::default()
        };
        let off = apply_chpx(&grpprl(&[(0x0800, &[0])]), base, base);
        assert!(!off.deleted);
    }

    #[test]
    fn walks_operands_of_every_length_class() {
        let bytes = grpprl(&[
            (0x0835, &[1]),          // spra 0: one byte
            (0x4A43, &[0x18, 0x00]), // spra 2: two bytes
            (0x6649, &[1, 0, 0, 0]), // spra 3: four bytes
        ]);
        let mut seen = Vec::new();
        walk(&bytes, |sprm, operand| seen.push((sprm, operand.len())));
        assert_eq!(seen, vec![(0x0835, 1), (0x4A43, 2), (0x6649, 4)]);
    }

    #[test]
    fn a_truncated_grpprl_stops_rather_than_reading_past_the_end() {
        // The operand is declared but absent.
        let bytes = vec![0x43, 0x4A];
        let mut seen = 0;
        walk(&bytes, |_, _| seen += 1);
        assert_eq!(seen, 0);
    }

    #[test]
    fn toggles_resolve_against_the_style_base() {
        let base = CharProps {
            bold: true,
            ..CharProps::default()
        };
        // 0x80 means "whatever the style says" — here, bold.
        let inherit = apply_chpx(&grpprl(&[(0x0835, &[0x80])]), CharProps::default(), base);
        assert!(inherit.bold, "0x80 should inherit the style's bold");

        // 0x81 means "the opposite of what the style says".
        let invert = apply_chpx(&grpprl(&[(0x0835, &[0x81])]), CharProps::default(), base);
        assert!(!invert.bold, "0x81 should invert the style's bold");

        // 0 and 1 are absolute.
        assert!(!apply_chpx(&grpprl(&[(0x0835, &[0])]), base, base).bold);
        assert!(apply_chpx(&grpprl(&[(0x0835, &[1])]), CharProps::default(), base).bold);
    }

    #[test]
    fn reads_the_character_property_sprms() {
        let bytes = grpprl(&[
            (0x0836, &[1]),          // italic
            (0x0837, &[1]),          // strike
            (0x083C, &[1]),          // vanish
            (0x2A3E, &[1]),          // underline, kind 1
            (0x4A43, &[0x18, 0x00]), // 24 half-points = 12pt
        ]);
        let props = apply_chpx(&bytes, CharProps::default(), CharProps::default());
        assert!(props.italic && props.strike && props.hidden && props.underline);
        assert_eq!(props.half_points, Some(24));
    }

    #[test]
    fn underline_kind_zero_means_no_underline() {
        let props = apply_chpx(
            &grpprl(&[(0x2A3E, &[0])]),
            CharProps::default(),
            CharProps::default(),
        );
        assert!(!props.underline);
    }

    #[test]
    fn reads_the_paragraph_property_sprms() {
        let bytes = grpprl(&[
            (0x2416, &[1]),          // in table
            (0x2417, &[1]),          // row terminator
            (0x2640, &[1]),          // outline level 1 -> heading 2
            (0x260A, &[2]),          // list level 2
            (0x460B, &[3, 0]),       // ilfo 3
            (0x6649, &[1, 0, 0, 0]), // table depth 1
        ]);
        let mut props = PapProps::default();
        apply_pap(&bytes, &[], &mut props);
        assert_eq!(props.in_table, Some(true));
        assert_eq!(props.ttp, Some(true));
        assert_eq!(props.outline, Some(Some(2)));
        assert_eq!(props.ilvl, Some(2));
        assert_eq!(props.ilfo, Some(3));
        assert_eq!(props.itap, Some(1));
    }

    #[test]
    fn outline_level_nine_means_body_text_not_a_heading() {
        let mut props = PapProps::default();
        apply_pap(&grpprl(&[(0x2640, &[9])]), &[], &mut props);
        assert_eq!(props.outline, Some(None), "level 9 is body text");
    }

    #[test]
    fn merge_lets_the_overlay_win_only_where_it_states_a_value() {
        let base = PapProps {
            ilfo: Some(1),
            ilvl: Some(0),
            ..PapProps::default()
        };
        let over = PapProps {
            ilvl: Some(2),
            ..PapProps::default()
        };
        let merged = base.merge(over);
        assert_eq!(merged.ilfo, Some(1), "not stated by the overlay");
        assert_eq!(merged.ilvl, Some(2), "stated by the overlay");
    }

    /// A run lifted off the baseline says something the letters do not.
    ///
    /// `sprmCIss` raises with 1 and lowers with 2 -- read out of the same
    /// document written by Word and by LibreOffice, which agree. Without it
    /// the .doc of a document said `H2O` where its .docx, .odt and .rtf all
    /// said `H<sub>2</sub>O`.
    #[test]
    fn reads_a_run_raised_or_lowered_off_the_baseline() {
        let base = CharProps::default();
        let raised = apply_chpx(&[0x48, 0x2A, 0x01], base, base);
        assert!(raised.superscript && !raised.subscript);

        let lowered = apply_chpx(&[0x48, 0x2A, 0x02], base, base);
        assert!(lowered.subscript && !lowered.superscript);

        let level = apply_chpx(&[0x48, 0x2A, 0x00], base, base);
        assert!(!level.superscript && !level.subscript);
    }

    #[test]
    fn parses_a_table_definition_with_its_boundaries() {
        // Two columns: cb, count, three boundaries, then two TC80 records.
        let mut operand = vec![0u8, 0];
        operand.push(2);
        for boundary in [0i16, 4000, 8000] {
            operand.extend_from_slice(&boundary.to_le_bytes());
        }
        // First cell starts a horizontal merge; second continues it.
        let mut tc80 = vec![0u8; 20];
        tc80[0] = 0x02;
        operand.extend_from_slice(&tc80);
        let mut tc80b = vec![0u8; 20];
        tc80b[0] = 0x01;
        operand.extend_from_slice(&tc80b);

        let tap = parse_tdef_table(&operand).expect("parsed");
        assert_eq!(tap.boundaries, vec![0, 4000, 8000]);
        assert_eq!(tap.cells.len(), 2);
        assert!(tap.cells[0].horz_first);
        assert!(tap.cells[1].horz_cont);
    }

    #[test]
    fn rejects_an_implausible_column_count() {
        assert!(parse_tdef_table(&[0, 0, 200]).is_none());
    }

    #[test]
    fn huge_papx_is_read_from_the_data_stream() {
        // The real grpprl lives in Data, length-prefixed, when it will not fit
        // in an FKP page.
        let inner = grpprl(&[(0x2640, &[0])]);
        let mut data = (inner.len() as u16).to_le_bytes().to_vec();
        data.extend_from_slice(&inner);

        let mut props = PapProps::default();
        apply_pap(&grpprl(&[(0x6646, &[0, 0, 0, 0])]), &data, &mut props);
        assert_eq!(props.outline, Some(Some(1)), "indirect grpprl not applied");
    }

    #[test]
    fn finds_the_character_style_reference() {
        assert_eq!(chpx_istd(&grpprl(&[(0x4A30, &[5, 0])])), Some(5));
        assert_eq!(chpx_istd(&grpprl(&[(0x0835, &[1])])), None);
    }
}
