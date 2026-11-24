// SPDX-License-Identifier: AGPL-3.0-or-later
//! Colour tokens for the reader's chrome: light and dark.
//!
//! The chrome is the menu bar, workspace rail, inspector, status bar and the
//! controls inside them. The document page is never tinted by these tokens; it
//! is painted in its own colours so what the reader sees matches the typeset
//! output.
//!
//! One accent colour (a calm blue) is used for the active workspace, focus,
//! and selection emphasis. Everything else is neutral.
//!
//! Every text token must pass WCAG AA (4.5:1) on the surface it is drawn on.
//! That is checked by a test over [`Palette::text_pairs`], not by eye.

use dewey::prelude::Color;

/// Which token set is in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
}

/// The colours of the chrome in one mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    /// Behind everything: the backdrop of the window.
    pub window: Color,
    /// Menu bar, workspace rail and status bar.
    pub surface: Color,
    /// The inspector panel and the list backgrounds.
    pub panel: Color,
    /// Dropdown menus, fields and buttons sitting on a surface.
    pub raised: Color,
    /// The workspace behind the document page.
    pub canvas: Color,
    /// Hairlines between regions.
    pub border: Color,
    /// Primary text.
    pub text: Color,
    /// Labels, hints and captions.
    pub text_muted: Color,
    /// Icons and controls that are not available yet. Deliberately low
    /// contrast; disabled controls are exempt from WCAG contrast, and this is
    /// the only place they are drawn in a muted tone.
    pub disabled: Color,
    /// The one accent: active workspace, focus ring, emphasis.
    pub accent: Color,
    /// Text drawn on the accent.
    pub accent_text: Color,
    /// Selected rows and the active menu.
    pub selection: Color,
    /// Background of a control under the pointer. Lighter than `selection`, so
    /// a hovered row that is also selected still reads as selected.
    pub hover: Color,
    pub danger: Color,
    pub success: Color,
    pub warn: Color,
    pub focus_ring: Color,
}

impl Palette {
    pub fn for_mode(mode: Mode) -> Palette {
        match mode {
            Mode::Light => Palette::light(),
            Mode::Dark => Palette::dark(),
        }
    }

    pub fn light() -> Palette {
        Palette {
            window: Color::hex("#F4F5F7"),
            surface: Color::hex("#FFFFFF"),
            panel: Color::hex("#F7F8FA"),
            raised: Color::hex("#FFFFFF"),
            canvas: Color::hex("#E4E7EC"),
            border: Color::hex("#D5DAE1"),
            text: Color::hex("#1A1F28"),
            text_muted: Color::hex("#5B6573"),
            disabled: Color::hex("#B4BCC8"),
            accent: Color::hex("#2563EB"),
            accent_text: Color::hex("#FFFFFF"),
            selection: Color::hex("#DCE8FB"),
            hover: Color::hex("#EEF2F8"),
            danger: Color::hex("#B42318"),
            success: Color::hex("#067647"),
            warn: Color::hex("#93370D"),
            focus_ring: Color::hex("#2563EB"),
        }
    }

    pub fn dark() -> Palette {
        Palette {
            window: Color::hex("#16181D"),
            surface: Color::hex("#1B1E25"),
            panel: Color::hex("#1E2129"),
            raised: Color::hex("#262A34"),
            canvas: Color::hex("#101216"),
            border: Color::hex("#2F3541"),
            text: Color::hex("#E6E9EF"),
            text_muted: Color::hex("#A3ACBA"),
            disabled: Color::hex("#4B5365"),
            accent: Color::hex("#7AAEFF"),
            accent_text: Color::hex("#0B1220"),
            selection: Color::hex("#22344F"),
            hover: Color::hex("#2A2F3B"),
            danger: Color::hex("#FF8A80"),
            success: Color::hex("#6CD39B"),
            warn: Color::hex("#F5B85C"),
            focus_ring: Color::hex("#7AAEFF"),
        }
    }

    /// Every text colour paired with the surface it is drawn on. The contrast
    /// test walks this list; a new text token must be added here.
    pub fn text_pairs(&self) -> Vec<(&'static str, Color, Color)> {
        vec![
            ("text on window", self.text, self.window),
            ("text on surface", self.text, self.surface),
            ("text on panel", self.text, self.panel),
            ("text on raised", self.text, self.raised),
            ("text on canvas", self.text, self.canvas),
            ("text on selection", self.text, self.selection),
            ("text on hover", self.text, self.hover),
            ("muted on hover", self.text_muted, self.hover),
            ("muted on window", self.text_muted, self.window),
            ("muted on surface", self.text_muted, self.surface),
            ("muted on panel", self.text_muted, self.panel),
            ("muted on raised", self.text_muted, self.raised),
            ("muted on canvas", self.text_muted, self.canvas),
            ("accent text on accent", self.accent_text, self.accent),
            ("accent as text on surface", self.accent, self.surface),
            ("accent as text on panel", self.accent, self.panel),
            ("danger on surface", self.danger, self.surface),
            ("success on surface", self.success, self.surface),
            ("warn on surface", self.warn, self.surface),
        ]
    }
}

/// WCAG 2.x contrast ratio between two colours, from 1.0 to 21.0.
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// WCAG relative luminance of an sRGB colour, ignoring alpha.
fn relative_luminance(c: Color) -> f32 {
    fn linear(channel: f32) -> f32 {
        if channel <= 0.03928 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_text_token_passes_aa_on_its_surface() {
        for (name, palette) in [("light", Palette::light()), ("dark", Palette::dark())] {
            for (pair, fg, bg) in palette.text_pairs() {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{name} {pair}: {ratio:.2}:1 is below 4.5:1"
                );
            }
        }
    }

    #[test]
    fn contrast_ratio_matches_the_wcag_definition() {
        let black_on_white = contrast_ratio(Color::BLACK, Color::WHITE);
        assert!((black_on_white - 21.0).abs() < 0.01, "{black_on_white}");
        assert!((contrast_ratio(Color::WHITE, Color::WHITE) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn disabled_icons_are_muted_but_still_visible_on_the_rail() {
        for (name, palette) in [("light", Palette::light()), ("dark", Palette::dark())] {
            let disabled = contrast_ratio(palette.disabled, palette.surface);
            let muted = contrast_ratio(palette.text_muted, palette.surface);
            assert!(disabled > 1.5, "{name} disabled icon is invisible: {disabled:.2}:1");
            assert!(
                disabled < muted,
                "{name} disabled icon ({disabled:.2}:1) is not quieter than muted text ({muted:.2}:1)"
            );
        }
    }

    #[test]
    fn modes_select_their_own_palette() {
        assert_eq!(Palette::for_mode(Mode::Light), Palette::light());
        assert_eq!(Palette::for_mode(Mode::Dark), Palette::dark());
        assert_ne!(Palette::light().window, Palette::dark().window);
    }
}
