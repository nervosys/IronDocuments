// SPDX-License-Identifier: AGPL-3.0-or-later
//! Office palettes and the palettes in Rodeo's desktop theme picker.
//!
//! The chrome is the menu bar, workspace rail, inspector, status bar and the
//! controls inside them. The document page is never tinted by these tokens; it
//! is painted in its own colours so what the reader sees matches the typeset
//! output.
//!
//! The accent follows the selected palette. The reader's text tokens also
//! account for its own control backgrounds.
//!
//! Every text token must pass WCAG AA (4.5:1) on the surface it is drawn on.
//! That is checked by a test over [`Palette::text_pairs`], not by eye.

use dewey::prelude::Color;

mod rodeo;
use rodeo::RODEO_PALETTES;

/// Which token set is in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
    HighContrastLight,
    HighContrastDark,
    Rodeo(RodeoTheme),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RodeoTheme(usize);

impl Mode {
    pub fn choices() -> impl Iterator<Item = Self> {
        [
            Self::Light,
            Self::Dark,
            Self::HighContrastLight,
            Self::HighContrastDark,
        ]
        .into_iter()
        .chain((0..RODEO_PALETTES.len()).map(|index| Self::Rodeo(RodeoTheme(index))))
    }

    pub fn is_high_contrast(self) -> bool {
        matches!(self, Self::HighContrastLight | Self::HighContrastDark)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "Office Light",
            Self::Dark => "Office Dark",
            Self::HighContrastLight => "High Contrast Light (AAA)",
            Self::HighContrastDark => "High Contrast Dark (AAA)",
            Self::Rodeo(RodeoTheme(index)) => RODEO_PALETTES[index].name,
        }
    }

    pub fn control_id(self) -> &'static str {
        match self {
            Self::Light => "theme-office-light",
            Self::Dark => "theme-office-dark",
            Self::HighContrastLight => "theme-high-contrast-light",
            Self::HighContrastDark => "theme-high-contrast-dark",
            Self::Rodeo(RodeoTheme(index)) => RODEO_PALETTES[index].control_id,
        }
    }
}

struct RodeoPalette {
    name: &'static str,
    control_id: &'static str,
    palette: Palette,
}

const fn rgb(value: u32) -> Color {
    Color {
        r: ((value >> 16) & 0xff) as f32 / 255.0,
        g: ((value >> 8) & 0xff) as f32 / 255.0,
        b: (value & 0xff) as f32 / 255.0,
        a: 1.0,
    }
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
    /// Accent-colored text on the app's backgrounds.
    pub accent_ink: Color,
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
            Mode::HighContrastLight => Palette::high_contrast_light(),
            Mode::HighContrastDark => Palette::high_contrast_dark(),
            Mode::Rodeo(RodeoTheme(index)) => RODEO_PALETTES[index].palette,
        }
    }

    pub const fn light() -> Palette {
        Palette {
            window: rgb(0xF4F5F7),
            surface: rgb(0xFFFFFF),
            panel: rgb(0xF7F8FA),
            raised: rgb(0xFFFFFF),
            canvas: rgb(0xE4E7EC),
            border: rgb(0xD5DAE1),
            text: rgb(0x1A1F28),
            text_muted: rgb(0x5B6573),
            disabled: rgb(0xB4BCC8),
            accent: rgb(0x2563EB),
            accent_ink: rgb(0x2563EB),
            accent_text: rgb(0xFFFFFF),
            selection: rgb(0xDCE8FB),
            hover: rgb(0xEEF2F8),
            danger: rgb(0xB42318),
            success: rgb(0x067647),
            warn: rgb(0x93370D),
            focus_ring: rgb(0x2563EB),
        }
    }

    pub const fn dark() -> Palette {
        Palette {
            window: rgb(0x16181D),
            surface: rgb(0x1B1E25),
            panel: rgb(0x1E2129),
            raised: rgb(0x262A34),
            canvas: rgb(0x101216),
            border: rgb(0x2F3541),
            text: rgb(0xE6E9EF),
            text_muted: rgb(0xA3ACBA),
            disabled: rgb(0x4B5365),
            accent: rgb(0x7AAEFF),
            accent_ink: rgb(0x7AAEFF),
            accent_text: rgb(0x0B1220),
            selection: rgb(0x22344F),
            hover: rgb(0x2A2F3B),
            danger: rgb(0xFF8A80),
            success: rgb(0x6CD39B),
            warn: rgb(0xF5B85C),
            focus_ring: rgb(0x7AAEFF),
        }
    }

    /// WCAG AAA (>= 7:1 on every text/surface pair) light chrome for low-vision users.
    pub const fn high_contrast_light() -> Palette {
        Palette {
            window: rgb(0xF2F4F7),
            surface: rgb(0xFFFFFF),
            panel: rgb(0xF5F6F8),
            raised: rgb(0xFFFFFF),
            canvas: rgb(0xE8EBF0),
            border: rgb(0x000000),
            text: rgb(0x000000),
            text_muted: rgb(0x1F2937),
            disabled: rgb(0x6B7280),
            accent: rgb(0x003399),
            accent_ink: rgb(0x003399),
            accent_text: rgb(0xFFFFFF),
            selection: rgb(0xCCE0FF),
            hover: rgb(0xDCEBFF),
            danger: rgb(0x8B0000),
            success: rgb(0x005A2B),
            warn: rgb(0x6E3200),
            focus_ring: rgb(0x000000),
        }
    }

    /// WCAG AAA (>= 7:1 on every text/surface pair) dark chrome for low-vision users.
    pub const fn high_contrast_dark() -> Palette {
        Palette {
            window: rgb(0x000000),
            surface: rgb(0x000000),
            panel: rgb(0x0A0C10),
            raised: rgb(0x11141B),
            canvas: rgb(0x000000),
            border: rgb(0xFFFFFF),
            text: rgb(0xFFFFFF),
            text_muted: rgb(0xE2E8F0),
            disabled: rgb(0x7A8496),
            accent: rgb(0x66D9FF),
            accent_ink: rgb(0x66D9FF),
            accent_text: rgb(0x000000),
            selection: rgb(0x113355),
            hover: rgb(0x162436),
            danger: rgb(0xFF9999),
            success: rgb(0x66FF99),
            warn: rgb(0xFFE066),
            focus_ring: rgb(0xFFE600),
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
            ("accent as text on surface", self.accent_ink, self.surface),
            ("accent as text on panel", self.accent_ink, self.panel),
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
    fn web_and_phone_shells_use_the_office_colors() {
        let rules: Vec<_> = include_str!("../web/index.html")
            .split(":root {")
            .skip(1)
            .map(|rule| rule.split_once('}').unwrap().0)
            .collect();
        assert_eq!(rules.len(), 2);
        let android = [
            include_str!("../android/app/src/main/res/values/reader_theme.xml"),
            include_str!("../android/app/src/main/res/values-night/reader_theme.xml"),
        ];
        let ios = include_str!("../ios/Reader/ViewController.swift");
        let hex = |color: Color| {
            let byte = |value: f32| (value * 255.0).round() as u8;
            format!(
                "{:02X}{:02X}{:02X}",
                byte(color.r),
                byte(color.g),
                byte(color.b)
            )
        };
        let light = Palette::light();
        let dark = Palette::dark();
        for (token, light, dark, android_token, ios_token) in [
            ("window", light.window, dark.window, true, Some("window")),
            ("surface", light.surface, dark.surface, true, None),
            ("panel", light.panel, dark.panel, false, None),
            ("raised", light.raised, dark.raised, false, None),
            ("canvas", light.canvas, dark.canvas, true, Some("canvas")),
            ("border", light.border, dark.border, false, None),
            ("text", light.text, dark.text, true, Some("text")),
            (
                "text-muted",
                light.text_muted,
                dark.text_muted,
                true,
                Some("muted"),
            ),
            ("accent", light.accent, dark.accent, true, Some("accent")),
            (
                "accent-text",
                light.accent_text,
                dark.accent_text,
                false,
                None,
            ),
            ("selection", light.selection, dark.selection, false, None),
            ("hover", light.hover, dark.hover, false, None),
            ("focus-ring", light.focus_ring, dark.focus_ring, false, None),
        ] {
            for (index, color) in [light, dark].into_iter().enumerate() {
                let web = format!("--{token}: #{};", hex(color).to_ascii_lowercase());
                assert!(rules[index].contains(&web), "missing web token {web}");
                if android_token {
                    let name = token.replace('-', "_");
                    let xml = format!("<color name=\"reader_{name}\">#{}</color>", hex(color));
                    assert!(android[index].contains(&xml), "missing Android token {xml}");
                }
            }
            if let Some(name) = ios_token {
                let swift = format!(
                    "static let {name} = color(0x{}, 0x{})",
                    hex(light),
                    hex(dark)
                );
                assert!(ios.contains(&swift), "missing iOS token {swift}");
            }
        }
    }

    #[test]
    fn every_text_token_passes_aa_on_its_surface() {
        for mode in Mode::choices() {
            let name = mode.name();
            let palette = Palette::for_mode(mode);
            for (pair, fg, bg) in palette.text_pairs() {
                let ratio = contrast_ratio(fg, bg);
                assert!(ratio >= 4.5, "{name} {pair}: {ratio:.2}:1 is below 4.5:1");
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
            assert!(
                disabled > 1.5,
                "{name} disabled icon is invisible: {disabled:.2}:1"
            );
            assert!(
                disabled < muted,
                "{name} disabled icon ({disabled:.2}:1) is not quieter than muted text ({muted:.2}:1)"
            );
        }
    }

    #[test]
    fn high_contrast_palettes_pass_wcag_aaa_on_every_surface() {
        for mode in [Mode::HighContrastLight, Mode::HighContrastDark] {
            assert!(mode.is_high_contrast());
            let name = mode.name();
            let palette = Palette::for_mode(mode);
            for (pair, fg, bg) in palette.text_pairs() {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 7.0,
                    "{name} {pair}: {ratio:.2}:1 is below WCAG AAA 7.0:1"
                );
            }
            let focus_ratio = contrast_ratio(palette.focus_ring, palette.surface);
            assert!(
                focus_ratio >= 7.0,
                "{name} focus ring on surface: {focus_ratio:.2}:1 is below 7.0:1"
            );
        }
    }

    #[test]
    fn modes_select_their_own_palette() {
        assert_eq!(Palette::for_mode(Mode::Light), Palette::light());
        assert_eq!(Palette::for_mode(Mode::Dark), Palette::dark());
        assert_eq!(
            Palette::for_mode(Mode::HighContrastLight),
            Palette::high_contrast_light()
        );
        assert_eq!(
            Palette::for_mode(Mode::HighContrastDark),
            Palette::high_contrast_dark()
        );
        assert_ne!(Palette::light().window, Palette::dark().window);
    }
}
