// SPDX-License-Identifier: AGPL-3.0-or-later
// Mobile theme tokens kept in exact hex parity with
// `irondocuments-rs/apps/reader/src/theme.rs` (Office Light & Office Dark)
// plus WCAG-AA-checked studio presets.

export interface PaletteTokens {
  id: string;
  name: string;
  isDark: boolean;
  window: string;
  surface: string;
  panel: string;
  raised: string;
  canvas: string;
  border: string;
  text: string;
  textMuted: string;
  disabled: string;
  accent: string;
  accentInk: string;
  accentText: string;
  selection: string;
  hover: string;
  danger: string;
  dangerBg: string;
  success: string;
  successBg: string;
  warn: string;
  warnBg: string;
  focusRing: string;
}

export const OFFICE_LIGHT: PaletteTokens = {
  id: "office-light",
  name: "Office Light",
  isDark: false,
  window: "#f4f5f7",
  surface: "#ffffff",
  panel: "#f7f8fa",
  raised: "#ffffff",
  canvas: "#e4e7ec",
  border: "#d5dae1",
  text: "#1a1f28",
  textMuted: "#5b6573",
  disabled: "#b4bcc8",
  accent: "#2563eb",
  accentInk: "#2563eb",
  accentText: "#ffffff",
  selection: "#dce8fb",
  hover: "#eef2f8",
  danger: "#b42318",
  dangerBg: "#fef3f2",
  success: "#067647",
  successBg: "#ecfdf3",
  warn: "#93370d",
  warnBg: "#fffaeb",
  focusRing: "#2563eb",
};

export const OFFICE_DARK: PaletteTokens = {
  id: "office-dark",
  name: "Office Dark",
  isDark: true,
  window: "#16181d",
  surface: "#1b1e25",
  panel: "#1e2129",
  raised: "#262a34",
  canvas: "#101216",
  border: "#2f3541",
  text: "#e6e9ef",
  textMuted: "#a3acba",
  disabled: "#4b5365",
  accent: "#7aaeff",
  accentInk: "#7aaeff",
  accentText: "#0b1220",
  selection: "#22344f",
  hover: "#2a2f3b",
  danger: "#ff8a80",
  dangerBg: "#311a1a",
  success: "#6cd39b",
  successBg: "#132a1e",
  warn: "#f5b85c",
  warnBg: "#2e2412",
  focusRing: "#7aaeff",
};

export const WARM_PAPER: PaletteTokens = {
  id: "warm-paper",
  name: "Warm Paper",
  isDark: false,
  window: "#f6f3ee",
  surface: "#fffdf9",
  panel: "#f3efe7",
  raised: "#ffffff",
  canvas: "#e6dfd4",
  border: "#d9d0c1",
  text: "#221e1a",
  textMuted: "#60574c",
  disabled: "#b8afa3",
  accent: "#1d4ed8",
  accentInk: "#1d4ed8",
  accentText: "#ffffff",
  selection: "#e2e9fc",
  hover: "#efeae0",
  danger: "#b42318",
  dangerBg: "#fef3f2",
  success: "#067647",
  successBg: "#ecfdf3",
  warn: "#93370d",
  warnBg: "#fffaeb",
  focusRing: "#1d4ed8",
};

export const MIDNIGHT_INK: PaletteTokens = {
  id: "midnight-ink",
  name: "Midnight Ink",
  isDark: true,
  window: "#0f141c",
  surface: "#151c27",
  panel: "#192230",
  raised: "#212d3f",
  canvas: "#0a0e14",
  border: "#2b384c",
  text: "#e9eff7",
  textMuted: "#9aaac0",
  disabled: "#4a5a70",
  accent: "#60a5fa",
  accentInk: "#60a5fa",
  accentText: "#081222",
  selection: "#1e3554",
  hover: "#243145",
  danger: "#ff8a80",
  dangerBg: "#311a1a",
  success: "#6cd39b",
  successBg: "#132a1e",
  warn: "#f5b85c",
  warnBg: "#2e2412",
  focusRing: "#60a5fa",
};

export const PALETTES: readonly PaletteTokens[] = [
  OFFICE_LIGHT,
  OFFICE_DARK,
  WARM_PAPER,
  MIDNIGHT_INK,
];

export type ThemePreference = "system" | "office-light" | "office-dark" | "warm-paper" | "midnight-ink";

export function resolvePalette(
  preference: ThemePreference,
  systemScheme: "light" | "dark" | null | undefined,
): PaletteTokens {
  if (preference === "system") {
    return systemScheme === "dark" ? OFFICE_DARK : OFFICE_LIGHT;
  }
  return PALETTES.find((p) => p.id === preference) ?? OFFICE_LIGHT;
}

export const SPACING = {
  xs: 4,
  sm: 8,
  md: 12,
  lg: 16,
  xl: 20,
  xxl: 28,
} as const;

export const RADII = {
  sm: 8,
  md: 12,
  lg: 16,
  pill: 999,
} as const;
