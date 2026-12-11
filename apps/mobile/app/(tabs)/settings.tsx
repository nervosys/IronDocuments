// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { AccessibilityInfo, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { useEngine } from "@/engine/EngineProvider";
import { isNativeRustModuleAvailable } from "@/engine/nativeBridge";
import { RADII, SPACING, ThemePreference } from "@/theme/palettes";
import { TextScaleOption, useTheme } from "@/theme/ThemeProvider";

const TEXT_SCALES: Array<{ value: TextScaleOption; label: string }> = [
  { value: 1, label: "100%" },
  { value: 1.15, label: "115%" },
  { value: 1.3, label: "130%" },
  { value: 1.5, label: "150%" },
];

export default function SettingsScreen() {
  const {
    palette,
    preference,
    setPreference,
    choices,
    textScale,
    setTextScale,
    enhancedSpacing,
    setEnhancedSpacing,
    reduceMotion,
    setReduceMotion,
    screenReaderEnabled,
    boldTextEnabled,
    scaled,
    lineHeightFor,
    borderWidth,
  } = useTheme();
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

  const selectTheme = (opt: { id: ThemePreference; label: string }) => {
    setPreference(opt.id);
    AccessibilityInfo.announceForAccessibility?.(`Theme set to ${opt.label}`);
  };

  return (
    <ScrollView
      style={[styles.screen, { backgroundColor: palette.window }]}
      contentContainerStyle={styles.content}
    >
      <View
        style={[
          styles.card,
          { backgroundColor: palette.surface, borderColor: palette.border, borderWidth },
        ]}
      >
        <Text
          accessibilityRole="header"
          style={[styles.sectionTitle, { color: palette.text, fontSize: scaled(16.5) }]}
        >
          Vision &amp; Accessibility
        </Text>
        <Text
          style={[
            styles.subtitle,
            { color: palette.textMuted, fontSize: scaled(13), lineHeight: lineHeightFor(13) },
          ]}
        >
          WCAG AAA (7:1+) High Contrast palettes, dynamic text magnification, WCAG 1.4.12 text
          spacing, and VoiceOver/TalkBack support.
        </Text>

        <Text style={[styles.subLabel, { color: palette.text, fontSize: scaled(13.5) }]}>
          Text Size
        </Text>
        <View style={styles.themeGrid} accessibilityRole="radiogroup" accessibilityLabel="Text size">
          {TEXT_SCALES.map((opt) => {
            const active = textScale === opt.value;
            return (
              <Pressable
                key={opt.label}
                accessibilityRole="radio"
                accessibilityState={{ selected: active }}
                accessibilityLabel={`Text size ${opt.label}`}
                onPress={() => {
                  setTextScale(opt.value);
                  AccessibilityInfo.announceForAccessibility?.(`Text size ${opt.label}`);
                }}
                style={[
                  styles.themeChip,
                  {
                    backgroundColor: active ? palette.accent : palette.panel,
                    borderColor: active ? palette.accent : palette.border,
                    borderWidth,
                  },
                ]}
              >
                <Text
                  style={[
                    styles.themeLabel,
                    { color: active ? palette.accentText : palette.text, fontSize: scaled(13.5) },
                  ]}
                >
                  {active ? "✓ " : ""}
                  {opt.label}
                </Text>
              </Pressable>
            );
          })}
        </View>

        <View style={styles.toggleRow}>
          <Pressable
            accessibilityRole="switch"
            accessibilityState={{ checked: enhancedSpacing }}
            accessibilityLabel="Enhanced text spacing"
            accessibilityHint="Increases line height and letter spacing for easier reading"
            onPress={() => setEnhancedSpacing(!enhancedSpacing)}
            style={[
              styles.toggleBtn,
              {
                backgroundColor: enhancedSpacing ? palette.selection : palette.panel,
                borderColor: enhancedSpacing ? palette.accent : palette.border,
                borderWidth,
              },
            ]}
          >
            <Text style={[styles.themeLabel, { color: palette.text, fontSize: scaled(13.5) }]}>
              {enhancedSpacing ? "✓ " : ""}Enhanced Text Spacing: {enhancedSpacing ? "On" : "Off"}
            </Text>
          </Pressable>

          <Pressable
            accessibilityRole="switch"
            accessibilityState={{ checked: reduceMotion }}
            accessibilityLabel="Reduce motion"
            onPress={() => setReduceMotion(!reduceMotion)}
            style={[
              styles.toggleBtn,
              {
                backgroundColor: reduceMotion ? palette.selection : palette.panel,
                borderColor: reduceMotion ? palette.accent : palette.border,
                borderWidth,
              },
            ]}
          >
            <Text style={[styles.themeLabel, { color: palette.text, fontSize: scaled(13.5) }]}>
              {reduceMotion ? "✓ " : ""}Reduce Motion: {reduceMotion ? "On" : "Off"}
            </Text>
          </Pressable>
        </View>

        <Text
          accessibilityLiveRegion="polite"
          style={[styles.osStatus, { color: palette.textMuted, fontSize: scaled(12.5) }]}
        >
          OS Assistive Status · Screen Reader: {screenReaderEnabled ? "Active" : "Off"} · Bold Text:{" "}
          {boldTextEnabled ? "On" : "Off"}
        </Text>
      </View>

      <View
        style={[
          styles.card,
          { backgroundColor: palette.surface, borderColor: palette.border, borderWidth },
        ]}
      >
        <Text
          accessibilityRole="header"
          style={[styles.sectionTitle, { color: palette.text, fontSize: scaled(16.5) }]}
        >
          Appearance &amp; High Contrast
        </Text>
        <Text
          style={[
            styles.subtitle,
            { color: palette.textMuted, fontSize: scaled(13), lineHeight: lineHeightFor(13) },
          ]}
        >
          Synced with IronDocuments Desktop Office Light/Dark (AA) and High Contrast Light/Dark
          (AAA 7:1+) palettes.
        </Text>
        <View
          style={styles.themeGrid}
          accessibilityRole="radiogroup"
          accessibilityLabel="Color theme"
        >
          {themeOptions.map((opt) => {
            const active = preference === opt.id;
            return (
              <Pressable
                key={opt.id}
                accessibilityRole="radio"
                accessibilityState={{ selected: active }}
                accessibilityLabel={opt.label}
                onPress={() => selectTheme(opt)}
                style={[
                  styles.themeChip,
                  {
                    backgroundColor: active ? palette.selection : palette.panel,
                    borderColor: active ? palette.accent : palette.border,
                    borderWidth,
                  },
                ]}
              >
                <View
                  style={[
                    styles.swatch,
                    { backgroundColor: opt.swatch, borderColor: palette.border },
                  ]}
                />
                <Text style={[styles.themeLabel, { color: palette.text, fontSize: scaled(13.5) }]}>
                  {active ? "✓ " : ""}
                  {opt.label}
                </Text>
              </Pressable>
            );
          })}
        </View>
      </View>

      <View
        style={[
          styles.card,
          { backgroundColor: palette.surface, borderColor: palette.border, borderWidth },
        ]}
      >
        <Text
          accessibilityRole="header"
          style={[styles.sectionTitle, { color: palette.text, fontSize: scaled(16.5) }]}
        >
          Engine Transport
        </Text>
        <Text style={[styles.metaRow, { color: palette.text, fontSize: scaled(13.5) }]}>
          Active mode: <Text style={{ fontWeight: "700" }}>{transportKind}</Text> (
          {ready ? "ready" : "initializing"})
        </Text>
        <Text
          style={[
            styles.subtitle,
            { color: palette.textMuted, fontSize: scaled(13), lineHeight: lineHeightFor(13) },
          ]}
        >
          Tier 1 runs the full Rust ADF/calc/proposal engine locally in Expo Go via WebAssembly.
          Tier 2 Native TurboModule ({nativeAvailable ? "available" : "requires EAS Prebuild"})
          swaps in with zero UI changes.
        </Text>
      </View>

      <View
        style={[
          styles.card,
          { backgroundColor: palette.surface, borderColor: palette.border, borderWidth },
        ]}
      >
        <Text
          accessibilityRole="header"
          style={[styles.sectionTitle, { color: palette.text, fontSize: scaled(16.5) }]}
        >
          LAN Companion &amp; adf-sync/v1
        </Text>
        <Text
          style={[
            styles.subtitle,
            { color: palette.textMuted, fontSize: scaled(13), lineHeight: lineHeightFor(13) },
          ]}
        >
          Connect to a desktop IronDocuments instance or self-hosted adf-sync relay for live
          delta convergence and ephemeral agent presence.
        </Text>
        <TextInput
          accessibilityLabel="LAN companion relay URL"
          accessibilityHint="Enter the HTTP or WebSocket address of your desktop relay"
          value={companionUrl}
          onChangeText={setCompanionUrl}
          autoCapitalize="none"
          autoCorrect={false}
          style={[
            styles.input,
            {
              backgroundColor: palette.raised,
              borderColor: palette.border,
              borderWidth,
              color: palette.text,
              fontSize: scaled(14),
            },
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
    borderRadius: RADII.md,
    padding: SPACING.lg,
    gap: SPACING.sm,
  },
  sectionTitle: { fontWeight: "700" },
  subLabel: { fontWeight: "700", marginTop: 4 },
  subtitle: { lineHeight: 19 },
  metaRow: { fontSize: 13.5 },
  osStatus: { marginTop: 4, fontWeight: "600" },
  themeGrid: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: SPACING.sm,
    marginTop: 4,
  },
  themeChip: {
    minHeight: 48,
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    borderRadius: RADII.sm,
    paddingHorizontal: 14,
    paddingVertical: 10,
  },
  toggleRow: {
    gap: SPACING.sm,
    marginTop: 4,
  },
  toggleBtn: {
    minHeight: 48,
    justifyContent: "center",
    borderRadius: RADII.sm,
    paddingHorizontal: 14,
    paddingVertical: 10,
  },
  swatch: {
    width: 14,
    height: 14,
    borderRadius: 7,
    borderWidth: 1,
  },
  themeLabel: { fontWeight: "600" },
  input: {
    minHeight: 48,
    borderRadius: RADII.sm,
    paddingHorizontal: 12,
    paddingVertical: 10,
  },
});
