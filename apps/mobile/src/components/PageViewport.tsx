// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { AccessibilityInfo, Pressable, ScrollView, StyleSheet, Text, View } from "react-native";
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
  const { palette, textScale, enhancedSpacing, borderWidth } = useTheme();
  const textRuns = ops.filter((op) => typeof op.text === "string" && op.text.trim().length > 0);
  const totalPages = Math.max(pageCount, 1);
  const effectiveScale = Math.min(Math.max(zoom * textScale, 0.85), 2.4);
  const useThemeSheet = Boolean(palette.isHighContrast || palette.isDark);
  const sheetBg = useThemeSheet ? palette.surface : "#ffffff";
  const sheetText = useThemeSheet ? palette.text : "#111827";
  const sheetMuted = useThemeSheet ? palette.textMuted : "#374151";
  const letterSpacing = enhancedSpacing ? 0.6 : 0;

  const handlePrev = () => {
    onPrev();
    if (page > 1) {
      AccessibilityInfo.announceForAccessibility?.(`Page ${page - 1} of ${totalPages}`);
    }
  };

  const handleNext = () => {
    onNext();
    if (page < totalPages) {
      AccessibilityInfo.announceForAccessibility?.(`Page ${page + 1} of ${totalPages}`);
    }
  };

  return (
    <View style={[styles.container, { backgroundColor: palette.canvas }]}>
      <ScrollView
        contentContainerStyle={styles.scrollContent}
        accessibilityLabel={`Document content, page ${page} of ${totalPages}`}
      >
        <View
          style={[
            styles.pageSheet,
            {
              backgroundColor: sheetBg,
              borderColor: palette.border,
              borderWidth,
            },
          ]}
        >
          <View
            style={[styles.pageHeaderRow, { borderBottomColor: palette.border }]}
            accessibilityRole="header"
          >
            <Text style={[styles.pageMeta, { color: sheetMuted, fontSize: 12 * textScale }]}>
              Page {page} of {totalPages}
            </Text>
            <Text style={[styles.pageMeta, { color: sheetMuted, fontSize: 12 * textScale }]}>
              {textRuns.length > 0 ? `${textRuns.length} text spans` : `${ops.length} draw ops`}
            </Text>
          </View>
          {textRuns.length > 0 ? (
            textRuns.map((run, idx) => {
              const isHeading = typeof run.size === "number" && run.size > 15;
              const baseSize = isHeading ? 18 : 14.5;
              const fontSize = Math.round(baseSize * effectiveScale * 10) / 10;
              const lineHeight = Math.round(fontSize * (enhancedSpacing ? 1.7 : 1.48));
              return (
                <Text
                  key={idx}
                  accessibilityRole={isHeading ? "header" : "text"}
                  style={[
                    styles.pageText,
                    {
                      color: sheetText,
                      fontSize,
                      lineHeight,
                      letterSpacing,
                      fontWeight: isHeading ? "700" : "400",
                      marginTop: isHeading ? 10 : 0,
                      marginBottom: enhancedSpacing ? 12 : 6,
                    },
                  ]}
                >
                  {run.text}
                </Text>
              );
            })
          ) : (
            <Text
              style={[
                styles.emptyPageHint,
                {
                  color: sheetMuted,
                  fontSize: Math.round(14 * effectiveScale),
                  lineHeight: Math.round(21 * effectiveScale),
                },
              ]}
            >
              Typeset canvas rendered locally ({ops.length} deterministic draw operations). Switch
              to Outline view for structured block reading.
            </Text>
          )}
        </View>
      </ScrollView>

      <View
        accessibilityRole="toolbar"
        accessibilityLabel="Page navigation and text zoom controls"
        style={[
          styles.floatingPill,
          { backgroundColor: palette.surface, borderColor: palette.border, borderWidth },
        ]}
      >
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Previous page"
          accessibilityState={{ disabled: page <= 1 }}
          style={styles.pillBtn}
          onPress={handlePrev}
          disabled={page <= 1}
        >
          <Text style={[styles.pillText, { color: page <= 1 ? palette.disabled : palette.text }]}>
            ‹ Prev
          </Text>
        </Pressable>
        <Text
          accessibilityLiveRegion="polite"
          accessibilityLabel={`Page ${page} of ${totalPages}`}
          style={[styles.pillCounter, { color: palette.text }]}
        >
          {page} / {totalPages}
        </Text>
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Next page"
          accessibilityState={{ disabled: page >= totalPages }}
          style={styles.pillBtn}
          onPress={handleNext}
          disabled={page >= totalPages}
        >
          <Text
            style={[
              styles.pillText,
              { color: page >= totalPages ? palette.disabled : palette.text },
            ]}
          >
            Next ›
          </Text>
        </Pressable>
        <View style={[styles.divider, { backgroundColor: palette.border }]} />
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Decrease text zoom"
          style={styles.pillBtn}
          onPress={onZoomOut}
        >
          <Text style={[styles.pillText, { color: palette.text }]}>−</Text>
        </Pressable>
        <Text
          accessibilityLiveRegion="polite"
          accessibilityLabel={`Zoom ${Math.round(zoom * 100)} percent`}
          style={[styles.pillCounter, { color: palette.text }]}
        >
          {Math.round(zoom * 100)}%
        </Text>
        <Pressable
          accessibilityRole="button"
          accessibilityLabel="Increase text zoom"
          style={styles.pillBtn}
          onPress={onZoomIn}
        >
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
    paddingBottom: 96,
    alignItems: "center",
  },
  pageSheet: {
    width: "100%",
    maxWidth: 680,
    minHeight: 480,
    borderRadius: RADII.md,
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
  },
  pageMeta: {
    fontWeight: "600",
  },
  pageText: {
    marginBottom: 6,
  },
  emptyPageHint: {
    lineHeight: 20,
  },
  floatingPill: {
    position: "absolute",
    bottom: SPACING.lg,
    alignSelf: "center",
    flexDirection: "row",
    alignItems: "center",
    gap: SPACING.xs,
    paddingHorizontal: SPACING.sm,
    paddingVertical: 4,
    borderRadius: RADII.pill,
    shadowColor: "#000",
    shadowOpacity: 0.14,
    shadowRadius: 12,
    shadowOffset: { width: 0, height: 4 },
    elevation: 5,
  },
  pillBtn: {
    minWidth: 48,
    minHeight: 48,
    alignItems: "center",
    justifyContent: "center",
    paddingHorizontal: SPACING.sm,
  },
  pillText: {
    fontSize: 14,
    fontWeight: "700",
  },
  pillCounter: {
    fontSize: 13,
    fontWeight: "700",
    paddingHorizontal: 4,
  },
  divider: {
    width: 1,
    height: 20,
  },
});
