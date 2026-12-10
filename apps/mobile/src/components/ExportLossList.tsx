// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { StyleSheet, Text, View } from "react-native";
import { ExportLoss } from "../engine/transport";
import { RADII, SPACING } from "../theme/palettes";
import { useTheme } from "../theme/ThemeProvider";

interface ExportLossListProps {
  losses: ExportLoss[];
  deliverable: boolean;
}

const SEVERITY_PREFIX: Record<ExportLoss["severity"], string> = {
  blocking: "[!]",
  warning: "[▲]",
  info: "[i]",
};

export function ExportLossList({ losses, deliverable }: ExportLossListProps) {
  const { palette, scaled, lineHeightFor, borderWidth } = useTheme();

  if (losses.length === 0) {
    return (
      <View
        accessibilityRole="summary"
        accessibilityLiveRegion="polite"
        style={[
          styles.cleanBanner,
          { backgroundColor: palette.successBg, borderColor: palette.success, borderWidth },
        ]}
      >
        <Text style={[styles.cleanText, { color: palette.success, fontSize: scaled(13.5) }]}>
          ✓ Clean export: no fidelity losses detected for this format.
        </Text>
      </View>
    );
  }

  return (
    <View style={styles.list} accessibilityLabel={`${losses.length} export fidelity findings`}>
      {!deliverable ? (
        <View
          accessibilityRole="alert"
          accessibilityLiveRegion="assertive"
          style={[
            styles.cleanBanner,
            { backgroundColor: palette.dangerBg, borderColor: palette.danger, borderWidth },
          ]}
        >
          <Text style={[styles.cleanText, { color: palette.danger, fontSize: scaled(13.5) }]}>
            [!] Export blocked until blocking items are resolved or another format is chosen.
          </Text>
        </View>
      ) : null}

      {losses.map((loss, idx) => {
        const colors =
          loss.severity === "blocking"
            ? { bg: palette.dangerBg, ink: palette.danger, badgeFg: palette.dangerText }
            : loss.severity === "warning"
              ? { bg: palette.warnBg, ink: palette.warn, badgeFg: palette.warnText }
              : { bg: palette.selection, ink: palette.accent, badgeFg: palette.accentText };

        return (
          <View
            key={`${loss.code}-${idx}`}
            accessible
            accessibilityLabel={`${loss.severity}: ${loss.message}`}
            style={[
              styles.item,
              { backgroundColor: colors.bg, borderColor: colors.ink, borderWidth },
            ]}
          >
            <View style={[styles.badge, { backgroundColor: colors.ink }]}>
              <Text style={[styles.badgeText, { color: colors.badgeFg, fontSize: scaled(11) }]}>
                {SEVERITY_PREFIX[loss.severity]} {loss.severity.toUpperCase()}
              </Text>
            </View>
            <View style={{ flex: 1 }}>
              <Text
                style={[
                  styles.message,
                  { color: palette.text, fontSize: scaled(13.5), lineHeight: lineHeightFor(13.5) },
                ]}
              >
                {loss.message}
              </Text>
              <Text style={[styles.meta, { color: palette.textMuted, fontSize: scaled(12) }]}>
                {loss.code}
                {loss.location ? ` · ${loss.location}` : ""}
                {typeof loss.count === "number" ? ` (${loss.count})` : ""}
              </Text>
            </View>
          </View>
        );
      })}
    </View>
  );
}

const styles = StyleSheet.create({
  list: {
    gap: SPACING.sm,
  },
  cleanBanner: {
    borderRadius: RADII.sm,
    padding: SPACING.md,
  },
  cleanText: {
    fontWeight: "700",
  },
  item: {
    flexDirection: "row",
    alignItems: "flex-start",
    gap: SPACING.sm,
    borderRadius: RADII.sm,
    padding: SPACING.md,
  },
  badge: {
    borderRadius: RADII.pill,
    paddingHorizontal: 8,
    paddingVertical: 4,
  },
  badgeText: {
    fontWeight: "700",
  },
  message: {
    lineHeight: 19,
  },
  meta: {
    marginTop: 3,
  },
});
