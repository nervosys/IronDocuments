// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { createContext, useContext, useMemo, useState } from "react";
import { useColorScheme } from "react-native";
import {
  PALETTES,
  PaletteTokens,
  ThemePreference,
  resolvePalette,
} from "./palettes";

interface ThemeContextValue {
  palette: PaletteTokens;
  preference: ThemePreference;
  setPreference: (next: ThemePreference) => void;
  choices: readonly PaletteTokens[];
}

const ThemeContext = createContext<ThemeContextValue | null>(null);

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const systemScheme = useColorScheme();
  const [preference, setPreference] = useState<ThemePreference>("system");

  const value = useMemo<ThemeContextValue>(
    () => ({
      palette: resolvePalette(preference, systemScheme),
      preference,
      setPreference,
      choices: PALETTES,
    }),
    [preference, systemScheme],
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
