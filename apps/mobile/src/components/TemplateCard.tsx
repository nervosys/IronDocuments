// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { Pressable, StyleSheet, Text, View } from "react-native";
import { TemplateSpec } from "../engine/transport";
import { RADII, SPACING } from "../theme/palettes";
import { useTheme } from "../theme/ThemeProvider";

const KIND_LABELS: Record<TemplateSpec["kind"], string> = {
  document: "Document",
  spreadsheet: "Spreadsheet",
  presentation: "Presentation",
  notebook: "Notebook",
};

interface TemplateCardProps {
  template: TemplateSpec;
  onPress: (template: TemplateSpec) => void;
}

export function TemplateCard({ template, onPress }: TemplateCardProps) {
  const { palette, scaled, lineHeightFor, borderWidth } = useTheme();

  return (
    <Pressable
      accessibilityRole="button"
      accessibilityLabel={`${template.title}, ${KIND_LABELS[template.kind]} template, ${template.params.length} parameters. ${template.summary}`}
      accessibilityHint="Opens template configuration screen"
      onPress={() => onPress(template)}
      style={({ pressed }) => [
        styles.card,
        {
          backgroundColor: pressed ? palette.hover : palette.surface,
          borderColor: palette.border,
          borderWidth,
        },
      ]}
    >
      <View style={styles.header}>
        <View style={[styles.kindPill, { backgroundColor: palette.selection }]}>
          <Text style={[styles.kindText, { color: palette.accentInk, fontSize: scaled(11.5) }]}>
            {KIND_LABELS[template.kind]}
          </Text>
        </View>
        <Text style={[styles.paramCount, { color: palette.textMuted, fontSize: scaled(12) }]}>
          {template.params.length} field{template.params.length === 1 ? "" : "s"}
        </Text>
      </View>
      <Text style={[styles.title, { color: palette.text, fontSize: scaled(16.5) }]}>
        {template.title}
      </Text>
      <Text
        style={[
          styles.summary,
          { color: palette.textMuted, fontSize: scaled(13.5), lineHeight: lineHeightFor(13.5) },
        ]}
        numberOfLines={3}
      >
        {template.summary}
      </Text>
      <View style={styles.footer}>
        <Text style={[styles.cta, { color: palette.accentInk, fontSize: scaled(13.5) }]}>
          Configure &amp; Launch →
        </Text>
      </View>
    </Pressable>
  );
}

const styles = StyleSheet.create({
  card: {
    borderRadius: RADII.md,
    borderWidth: 1,
    padding: SPACING.lg,
    marginBottom: SPACING.md,
    shadowColor: "#0f172a",
    shadowOpacity: 0.05,
    shadowRadius: 8,
    shadowOffset: { width: 0, height: 2 },
    elevation: 2,
  },
  header: {
    flexDirection: "row",
    justifyContent: "space-between",
    alignItems: "center",
    marginBottom: SPACING.sm,
  },
  kindPill: {
    paddingHorizontal: 10,
    paddingVertical: 3,
    borderRadius: RADII.pill,
  },
  kindText: {
    fontSize: 11.5,
    fontWeight: "700",
    letterSpacing: 0.3,
  },
  paramCount: {
    fontSize: 12,
    fontWeight: "500",
  },
  title: {
    fontSize: 16.5,
    fontWeight: "700",
    letterSpacing: -0.2,
    marginBottom: 4,
  },
  summary: {
    fontSize: 13.5,
    lineHeight: 19,
    marginBottom: SPACING.md,
  },
  footer: {
    flexDirection: "row",
    justifyContent: "flex-end",
  },
  cta: {
    fontSize: 13,
    fontWeight: "600",
  },
});
