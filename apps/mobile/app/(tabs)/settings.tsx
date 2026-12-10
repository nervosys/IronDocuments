// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { useEngine } from "@/engine/EngineProvider";
import { isNativeRustModuleAvailable } from "@/engine/nativeBridge";
import { RADII, SPACING, ThemePreference } from "@/theme/palettes";
import { useTheme } from "@/theme/ThemeProvider";

export default function SettingsScreen() {
  const { palette, preference, setPreference, choices } = useTheme();
  const { ready, transportKind, companionUrl, setCompanionUrl } = useEngine();
  const nativeAvailable = isNativeRustModuleAvailable();

  const themeOptions: Array<{ id: ThemePreference; label: string; swatch: string }> = [
    { id: "system", label: "Match System", swatch: palette.accent },
    ...choices.map((p) => ({
      id: p.id as ThemePreference,
      label: p.name,
      swatch: p.surface,
    })),
  ];

  return (
    <ScrollView
      style={[styles.screen, { backgroundColor: palette.window }]}
      contentContainerStyle={styles.content}
    >
      <View style={[styles.card, { backgroundColor: palette.surface, borderColor: palette.border }]}>
        <Text style={[styles.sectionTitle, { color: palette.text }]}>Appearance</Text>
        <Text style={[styles.subtitle, { color: palette.textMuted }]}>
          Synced with IronDocuments Desktop Office Light & Dark WCAG AA palettes.
        </Text>
        <View style={styles.themeGrid}>
          {themeOptions.map((opt) => {
            const active = preference === opt.id;
            return (
              <Pressable
                key={opt.id}
                onPress={() => setPreference(opt.id)}
                style={[
                  styles.themeChip,
                  {
                    backgroundColor: active ? palette.selection : palette.panel,
                    borderColor: active ? palette.accent : palette.border,
                  },
                ]}
              >
                <View
                  style={[
                    styles.swatch,
                    { backgroundColor: opt.swatch, borderColor: palette.border },
                  ]}
                />
                <Text style={[styles.themeLabel, { color: palette.text }]}>{opt.label}</Text>
              </Pressable>
            );
          })}
        </View>
      </View>

      <View style={[styles.card, { backgroundColor: palette.surface, borderColor: palette.border }]}>
        <Text style={[styles.sectionTitle, { color: palette.text }]}>Engine Transport</Text>
        <Text style={[styles.metaRow, { color: palette.text }]}>
          Active mode: <Text style={{ fontWeight: "700" }}>{transportKind}</Text> (
          {ready ? "ready" : "initializing"})
        </Text>
        <Text style={[styles.subtitle, { color: palette.textMuted }]}>
          Tier 1 runs the full Rust ADF/calc/proposal engine locally in Expo Go via WebAssembly.
          Tier 2 Native TurboModule ({nativeAvailable ? "available" : "requires EAS Prebuild"})
          swaps in with zero UI changes.
        </Text>
      </View>

      <View style={[styles.card, { backgroundColor: palette.surface, borderColor: palette.border }]}>
        <Text style={[styles.sectionTitle, { color: palette.text }]}>
          LAN Companion & adf-sync/v1
        </Text>
        <Text style={[styles.subtitle, { color: palette.textMuted }]}>
          Connect to a desktop IronDocuments instance or self-hosted adf-sync relay for live
          delta convergence and ephemeral agent presence.
        </Text>
        <TextInput
          value={companionUrl}
          onChangeText={setCompanionUrl}
          autoCapitalize="none"
          autoCorrect={false}
          style={[
            styles.input,
            { backgroundColor: palette.raised, borderColor: palette.border, color: palette.text },
          ]}
        />
      </View>
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  content: { padding: SPACING.lg, gap: SPACING.md, paddingBottom: SPACING.xxl },
  card: {
    borderWidth: 1,
    borderRadius: RADII.md,
    padding: SPACING.lg,
    gap: SPACING.sm,
  },
  sectionTitle: { fontSize: 16, fontWeight: "700" },
  subtitle: { fontSize: 13, lineHeight: 18 },
  metaRow: { fontSize: 13.5 },
  themeGrid: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: SPACING.sm,
    marginTop: 4,
  },
  themeChip: {
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: 12,
    paddingVertical: 9,
  },
  swatch: {
    width: 14,
    height: 14,
    borderRadius: 7,
    borderWidth: 1,
  },
  themeLabel: { fontSize: 13, fontWeight: "600" },
  input: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: 12,
    paddingVertical: 10,
    fontSize: 13.5,
  },
});
