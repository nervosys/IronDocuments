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

export function ExportLossList({ losses, deliverable }: ExportLossListProps) {
  const { palette } = useTheme();

  if (losses.length === 0) {
    return (
      <View
        style={[
          styles.cleanBanner,
          { backgroundColor: palette.successBg, borderColor: palette.success },
        ]}
      >
        <Text style={[styles.cleanText, { color: palette.success }]}>
          Clean export: no fidelity losses detected for this format.
        </Text>
      </View>
    );
  }

  return (
    <View style={styles.list}>
      {!deliverable ? (
        <View
          style={[
            styles.cleanBanner,
            { backgroundColor: palette.dangerBg, borderColor: palette.danger },
          ]}
        >
          <Text style={[styles.cleanText, { color: palette.danger }]}>
            Export blocked until blocking items are resolved or another format is chosen.
          </Text>
        </View>
      ) : null}

      {losses.map((loss, idx) => {
        const colors =
          loss.severity === "blocking"
            ? { bg: palette.dangerBg, ink: palette.danger }
            : loss.severity === "warning"
              ? { bg: palette.warnBg, ink: palette.warn }
              : { bg: palette.selection, ink: palette.accentInk };

        return (
          <View
            key={`${loss.code}-${idx}`}
            style={[styles.item, { backgroundColor: colors.bg, borderColor: colors.ink }]}
          >
            <View style={[styles.badge, { backgroundColor: colors.ink }]}>
              <Text style={styles.badgeText}>{loss.severity.toUpperCase()}</Text>
            </View>
            <View style={{ flex: 1 }}>
              <Text style={[styles.message, { color: palette.text }]}>{loss.message}</Text>
              <Text style={[styles.meta, { color: palette.textMuted }]}>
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
    borderWidth: 1,
    borderRadius: RADII.sm,
    padding: SPACING.md,
  },
  cleanText: {
    fontSize: 13,
    fontWeight: "600",
  },
  item: {
    flexDirection: "row",
    alignItems: "flex-start",
    gap: SPACING.sm,
    borderWidth: 1,
    borderRadius: RADII.sm,
    padding: SPACING.md,
  },
  badge: {
    borderRadius: RADII.pill,
    paddingHorizontal: 8,
    paddingVertical: 3,
  },
  badgeText: {
    color: "#ffffff",
    fontSize: 10.5,
    fontWeight: "700",
  },
  message: {
    fontSize: 13,
    lineHeight: 18,
  },
  meta: {
    fontSize: 11.5,
    marginTop: 2,
  },
});
