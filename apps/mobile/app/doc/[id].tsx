// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useCallback, useEffect, useState } from "react";
import { Alert, Pressable, ScrollView, StyleSheet, Text, View } from "react-native";
import { useRouter } from "expo-router";
import * as FileSystem from "expo-file-system";
import * as Sharing from "expo-sharing";
import { PageViewport } from "@/components/PageViewport";
import { SheetGrid } from "@/components/SheetGrid";
import { useEngine } from "@/engine/EngineProvider";
import { BlockSummary, CanvasOp, CellRegionWindow } from "@/engine/transport";
import { RADII, SPACING } from "@/theme/palettes";
import { useTheme } from "@/theme/ThemeProvider";

type StudioMode = "read" | "structure";

export default function DocumentStudioScreen() {
  const { palette, scaled, lineHeightFor, borderWidth } = useTheme();
  const { client, activeDoc, refreshState } = useEngine();
  const router = useRouter();

  const [mode, setMode] = useState<StudioMode>(
    activeDoc?.kind === "spreadsheet" ? "structure" : "read",
  );
  const [page, setPage] = useState(1);
  const [pageCount, setPageCount] = useState(activeDoc?.pages ?? 1);
  const [zoom, setZoom] = useState(1);
  const [ops, setOps] = useState<CanvasOp[]>([]);
  const [blocks, setBlocks] = useState<BlockSummary[]>([]);
  const [sheetWindow, setSheetWindow] = useState<CellRegionWindow | null>(null);

  const loadContent = useCallback(async () => {
    try {
      const [rendered, count] = await Promise.all([
        client.renderPage(390, 620, zoom),
        client.pageCount(),
      ]);
      setOps(rendered);
      setPageCount(Math.max(count, 1));

      if (activeDoc?.kind === "spreadsheet") {
        const region = (await client.getCellRegion(0, 0, 0, 12, 6)) as unknown as CellRegionWindow;
        setSheetWindow(region);
      } else {
        const blk = await client.getBlocks();
        setBlocks((blk.blocks as BlockSummary[]) ?? []);
      }
    } catch {
      // Document may not be open yet.
    }
  }, [activeDoc?.kind, client, zoom]);

  useEffect(() => {
    void loadContent();
  }, [loadContent, page]);

  const turnPage = async (delta: number) => {
    const target = Math.max(1, Math.min(page + delta, pageCount));
    if (target === page) return;
    await client.gotoPage(target);
    setPage(target);
  };

  const saveAndShareAdf = async () => {
    try {
      const delivery = await client.prepareSave();
      if (typeof delivery.error === "string") {
        Alert.alert("Could not prepare ADF", delivery.error);
        return;
      }
      const bytes = delivery.bytes as number[];
      let binary = "";
      for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
      const base64 = btoa(binary);
      const path = `${FileSystem.cacheDirectory ?? ""}document.adf`;
      await FileSystem.writeAsStringAsync(path, base64, {
        encoding: FileSystem.EncodingType.Base64,
      });
      await client.acknowledgeSave(String(delivery.token));
      await refreshState();
      if (await Sharing.isAvailableAsync()) {
        await Sharing.shareAsync(path, { mimeType: "application/vnd.nervosys.adf" });
      } else {
        Alert.alert("Saved", `Wrote ${bytes.length} bytes to ${path}`);
      }
    } catch (err) {
      Alert.alert("Save failed", err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <View style={[styles.screen, { backgroundColor: palette.window }]}>
      <View
        style={[
          styles.topBar,
          { backgroundColor: palette.surface, borderBottomColor: palette.border },
        ]}
      >
        <View
          accessibilityRole="tablist"
          accessibilityLabel="Document view mode"
          style={[
            styles.segmented,
            { backgroundColor: palette.panel, borderColor: palette.border, borderWidth },
          ]}
        >
          <Pressable
            accessibilityRole="tab"
            accessibilityState={{ selected: mode === "read" }}
            accessibilityLabel="Page reading view"
            onPress={() => setMode("read")}
            style={[
              styles.segBtn,
              mode === "read" ? { backgroundColor: palette.accent } : null,
            ]}
          >
            <Text
              style={[
                styles.segText,
                { color: mode === "read" ? palette.accentText : palette.text, fontSize: scaled(13.5) },
              ]}
            >
              Page
            </Text>
          </Pressable>
          <Pressable
            accessibilityRole="tab"
            accessibilityState={{ selected: mode === "structure" }}
            accessibilityLabel={activeDoc?.kind === "spreadsheet" ? "Spreadsheet grid view" : "Structured outline view"}
            onPress={() => setMode("structure")}
            style={[
              styles.segBtn,
              mode === "structure" ? { backgroundColor: palette.accent } : null,
            ]}
          >
            <Text
              style={[
                styles.segText,
                { color: mode === "structure" ? palette.accentText : palette.text, fontSize: scaled(13.5) },
              ]}
            >
              {activeDoc?.kind === "spreadsheet" ? "Grid" : "Outline"}
            </Text>
          </Pressable>
        </View>

        <View style={styles.barActions}>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Export document"
            onPress={() => router.push("/export/active")}
            style={[
              styles.barBtn,
              { backgroundColor: palette.panel, borderColor: palette.border, borderWidth },
            ]}
          >
            <Text style={[styles.barBtnText, { color: palette.text, fontSize: scaled(13.5) }]}>
              Export
            </Text>
          </Pressable>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Save native ADF document"
            onPress={() => void saveAndShareAdf()}
            style={[styles.barBtn, { backgroundColor: palette.accent, borderColor: palette.accent }]}
          >
            <Text style={[styles.barBtnText, { color: palette.accentText, fontSize: scaled(13.5) }]}>
              Save ADF
            </Text>
          </Pressable>
        </View>
      </View>

      {mode === "read" ? (
        <PageViewport
          ops={ops}
          page={page}
          pageCount={pageCount}
          zoom={zoom}
          onPrev={() => void turnPage(-1)}
          onNext={() => void turnPage(1)}
          onZoomIn={() => setZoom((z) => Math.min(z * 1.2, 2))}
          onZoomOut={() => setZoom((z) => Math.max(z / 1.2, 0.75))}
        />
      ) : activeDoc?.kind === "spreadsheet" ? (
        <SheetGrid windowData={sheetWindow} />
      ) : (
        <ScrollView contentContainerStyle={styles.outlineContent}>
          {blocks.map((block) => (
            <View
              key={block.id ? `${block.id.counter}:${block.id.actor}` : String(block.index)}
              accessible
              accessibilityLabel={`Block ${block.index + 1}, by ${block.author}${block.by_agent ? " (agent)" : ""}: ${block.text || "Non-text block"}`}
              style={[
                styles.blockCard,
                { backgroundColor: palette.surface, borderColor: palette.border, borderWidth },
              ]}
            >
              <View style={styles.blockMeta}>
                <Text style={[styles.blockIndex, { color: palette.accentInk, fontSize: scaled(12) }]}>
                  #{block.index + 1}
                  {block.id ? ` · ${block.id.counter}:${block.id.actor}` : ""}
                </Text>
                <Text style={[styles.blockAuthor, { color: palette.textMuted, fontSize: scaled(12) }]}>
                  {block.author}
                  {block.by_agent ? " (agent)" : ""}
                </Text>
              </View>
              <Text
                style={[
                  styles.blockText,
                  { color: palette.text, fontSize: scaled(14.5), lineHeight: lineHeightFor(14.5) },
                ]}
              >
                {block.text || "(Non-text block)"}
              </Text>
            </View>
          ))}
        </ScrollView>
      )}
    </View>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  topBar: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    paddingHorizontal: SPACING.md,
    paddingVertical: SPACING.sm,
    borderBottomWidth: 1,
    gap: SPACING.sm,
  },
  segmented: {
    flexDirection: "row",
    borderRadius: RADII.sm,
    borderWidth: 1,
    padding: 2,
  },
  segBtn: {
    minHeight: 44,
    justifyContent: "center",
    paddingHorizontal: 14,
    paddingVertical: 8,
    borderRadius: 6,
  },
  segText: {
    fontSize: 13,
    fontWeight: "700",
  },
  barActions: {
    flexDirection: "row",
    gap: 8,
  },
  barBtn: {
    minHeight: 48,
    justifyContent: "center",
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: 14,
    paddingVertical: 8,
  },
  barBtnText: {
    fontSize: 13,
    fontWeight: "700",
  },
  outlineContent: {
    padding: SPACING.lg,
    gap: SPACING.sm,
  },
  blockCard: {
    borderWidth: 1,
    borderRadius: RADII.md,
    padding: SPACING.md,
    gap: 6,
  },
  blockMeta: {
    flexDirection: "row",
    justifyContent: "space-between",
  },
  blockIndex: { fontSize: 11.5, fontWeight: "700" },
  blockAuthor: { fontSize: 11.5 },
  blockText: { fontSize: 14, lineHeight: 20 },
});
