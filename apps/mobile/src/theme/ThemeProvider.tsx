// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import { AccessibilityInfo, useColorScheme } from "react-native";
import {
  PALETTES,
  PaletteTokens,
  ThemePreference,
  resolvePalette,
} from "./palettes";

export type TextScaleOption = 1 | 1.15 | 1.3 | 1.5;

interface ThemeContextValue {
  palette: PaletteTokens;
  preference: ThemePreference;
  setPreference: (next: ThemePreference) => void;
  choices: readonly PaletteTokens[];
  textScale: TextScaleOption;
  setTextScale: (next: TextScaleOption) => void;
  enhancedSpacing: boolean;
  setEnhancedSpacing: (next: boolean) => void;
  reduceMotion: boolean;
  setReduceMotion: (next: boolean) => void;
  screenReaderEnabled: boolean;
  boldTextEnabled: boolean;
  scaled: (basePx: number) => number;
  lineHeightFor: (basePx: number) => number;
  borderWidth: number;
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const systemScheme = useColorScheme();
  const [preference, setPreference] = useState<ThemePreference>("system");
  const [textScale, setTextScale] = useState<TextScaleOption>(1);
  const [enhancedSpacing, setEnhancedSpacing] = useState(false);
  const [reduceMotionOverride, setReduceMotionOverride] = useState<boolean | null>(null);
  const [osReduceMotion, setOsReduceMotion] = useState(false);
  const [screenReaderEnabled, setScreenReaderEnabled] = useState(false);
  const [boldTextEnabled, setBoldTextEnabled] = useState(false);

  useEffect(() => {
    let active = true;
    AccessibilityInfo.isReduceMotionEnabled?.()
      .then((v) => {
        if (active) setOsReduceMotion(Boolean(v));
      })
      .catch(() => {});
    AccessibilityInfo.isScreenReaderEnabled?.()
      .then((v) => {
        if (active) setScreenReaderEnabled(Boolean(v));
      })
      .catch(() => {});
    AccessibilityInfo.isBoldTextEnabled?.()
      .then((v) => {
        if (active) setBoldTextEnabled(Boolean(v));
      })
      .catch(() => {});

    const subs = [
      AccessibilityInfo.addEventListener?.("reduceMotionChanged", (v) => setOsReduceMotion(Boolean(v))),
      AccessibilityInfo.addEventListener?.("screenReaderChanged", (v) => setScreenReaderEnabled(Boolean(v))),
      AccessibilityInfo.addEventListener?.("boldTextChanged", (v) => setBoldTextEnabled(Boolean(v))),
    ];
    return () => {
      active = false;
      for (const s of subs) s?.remove?.();
    };
  }, []);

  const palette = useMemo(
    () => resolvePalette(preference, systemScheme),
    [preference, systemScheme],
  );
  const reduceMotion = reduceMotionOverride ?? osReduceMotion;
  const scaled = useCallback((basePx: number) => Math.round(basePx * textScale * 10) / 10, [textScale]);
  const lineHeightFor = useCallback(
    (basePx: number) => Math.round(basePx * textScale * (enhancedSpacing ? 1.65 : 1.42)),
    [textScale, enhancedSpacing],
  );

  const value = useMemo<ThemeContextValue>(
    () => ({
      palette,
      preference,
      setPreference,
      choices: PALETTES,
      textScale,
      setTextScale,
      enhancedSpacing,
      setEnhancedSpacing,
      reduceMotion,
      setReduceMotion: (next: boolean) => setReduceMotionOverride(next),
      screenReaderEnabled,
      boldTextEnabled,
      scaled,
      lineHeightFor,
      borderWidth: palette.isHighContrast ? 2 : 1,
    }),
    [
      palette,
      preference,
      textScale,
      enhancedSpacing,
      reduceMotion,
      screenReaderEnabled,
      boldTextEnabled,
      scaled,
      lineHeightFor,
    ],
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeContextValue {
  const ctx = useContext(ThemeContext);
  if (!ctx) {
    throw new Error("useTheme must be used inside ThemeProvider");
  }
  return ctx;
}
