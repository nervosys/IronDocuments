// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { Pressable, ScrollView, StyleSheet, Text, View } from "react-native";
import { CanvasOp } from "../engine/transport";
import { RADII, SPACING } from "../theme/palettes";
import { useTheme } from "../theme/ThemeProvider";

interface PageViewportProps {
  ops: CanvasOp[];
  page: number;
  pageCount: number;
  zoom: number;
  onPrev: () => void;
  onNext: () => void;
  onZoomIn: () => void;
  onZoomOut: () => void;
}

export function PageViewport({
  ops,
  page,
  pageCount,
  zoom,
  onPrev,
  onNext,
  onZoomIn,
  onZoomOut,
}: PageViewportProps) {
  const { palette } = useTheme();
  const textRuns = ops.filter((op) => typeof op.text === "string" && op.text.trim().length > 0);

  return (
    <View style={[styles.container, { backgroundColor: palette.canvas }]}>
      <ScrollView contentContainerStyle={styles.scrollContent}>
        <View
          style={[
            styles.pageSheet,
            {
              backgroundColor: "#ffffff",
              borderColor: palette.border,
              transform: [{ scale: Math.min(Math.max(zoom, 0.75), 1.6) }],
            },
          ]}
        >
          <View style={styles.pageHeaderRow}>
            <Text style={styles.pageMeta}>
              Page {page} of {Math.max(pageCount, 1)}
            </Text>
            <Text style={styles.pageMeta}>{ops.length} draw ops</Text>
          </View>
          {textRuns.length > 0 ? (
            textRuns.slice(0, 60).map((run, idx) => (
              <Text
                key={idx}
                style={[
                  styles.pageText,
                  typeof run.size === "number" && run.size > 15 ? styles.pageHeading : null,
                ]}
              >
                {run.text}
              </Text>
            ))
          ) : (
            <Text style={styles.emptyPageHint}>
              Typeset canvas rendered locally ({ops.length} deterministic draw operations).
            </Text>
          )}
        </View>
      </ScrollView>

      <View
        style={[
          styles.floatingPill,
          { backgroundColor: palette.surface, borderColor: palette.border },
        ]}
      >
        <Pressable style={styles.pillBtn} onPress={onPrev} disabled={page <= 1}>
          <Text style={[styles.pillText, { color: page <= 1 ? palette.disabled : palette.text }]}>
            ‹ Prev
          </Text>
        </Pressable>
        <Text style={[styles.pillCounter, { color: palette.textMuted }]}>
          {page} / {Math.max(pageCount, 1)}
        </Text>
        <Pressable style={styles.pillBtn} onPress={onNext} disabled={page >= pageCount}>
          <Text
            style={[
              styles.pillText,
              { color: page >= pageCount ? palette.disabled : palette.text },
            ]}
          >
            Next ›
          </Text>
        </Pressable>
        <View style={[styles.divider, { backgroundColor: palette.border }]} />
        <Pressable style={styles.pillBtn} onPress={onZoomOut}>
          <Text style={[styles.pillText, { color: palette.text }]}>−</Text>
        </Pressable>
        <Text style={[styles.pillCounter, { color: palette.textMuted }]}>
          {Math.round(zoom * 100)}%
        </Text>
        <Pressable style={styles.pillBtn} onPress={onZoomIn}>
          <Text style={[styles.pillText, { color: palette.text }]}>+</Text>
        </Pressable>
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  container: {
    flex: 1,
    position: "relative",
  },
  scrollContent: {
    padding: SPACING.lg,
    paddingBottom: 88,
    alignItems: "center",
  },
  pageSheet: {
    width: "100%",
    maxWidth: 680,
    minHeight: 480,
    borderRadius: RADII.md,
    borderWidth: 1,
    padding: SPACING.xl,
    shadowColor: "#0f172a",
    shadowOpacity: 0.1,
    shadowRadius: 16,
    shadowOffset: { width: 0, height: 6 },
    elevation: 4,
  },
  pageHeaderRow: {
    flexDirection: "row",
    justifyContent: "space-between",
    marginBottom: SPACING.md,
    paddingBottom: SPACING.sm,
    borderBottomWidth: 1,
    borderBottomColor: "#e5e7eb",
  },
  pageMeta: {
    fontSize: 11.5,
    fontWeight: "600",
    color: "#6b7280",
  },
  pageText: {
    fontSize: 14,
    lineHeight: 22,
    color: "#111827",
    marginBottom: 6,
  },
  pageHeading: {
    fontSize: 18,
    fontWeight: "700",
    marginTop: 8,
    marginBottom: 8,
  },
  emptyPageHint: {
    fontSize: 13.5,
    color: "#4b5563",
    lineHeight: 20,
  },
  floatingPill: {
    position: "absolute",
    bottom: SPACING.lg,
    alignSelf: "center",
    flexDirection: "row",
    alignItems: "center",
    gap: SPACING.sm,
    paddingHorizontal: SPACING.md,
    paddingVertical: SPACING.sm,
    borderRadius: RADII.pill,
    borderWidth: 1,
    shadowColor: "#000",
    shadowOpacity: 0.14,
    shadowRadius: 12,
    shadowOffset: { width: 0, height: 4 },
    elevation: 5,
  },
  pillBtn: {
    paddingHorizontal: SPACING.sm,
    paddingVertical: 4,
  },
  pillText: {
    fontSize: 13.5,
    fontWeight: "600",
  },
  pillCounter: {
    fontSize: 12.5,
    fontWeight: "600",
  },
  divider: {
    width: 1,
    height: 16,
  },
});
