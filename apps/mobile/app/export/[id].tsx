// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useEffect, useState } from "react";
import { Alert, Pressable, ScrollView, StyleSheet, Text, View } from "react-native";
import * as FileSystem from "expo-file-system";
import * as Sharing from "expo-sharing";
import { ExportLossList } from "@/components/ExportLossList";
import { useEngine } from "@/engine/EngineProvider";
import { ExportPreview } from "@/engine/transport";
import { RADII, SPACING } from "@/theme/palettes";
import { useTheme } from "@/theme/ThemeProvider";

const FORMATS = [
  { id: "pdf", label: "PDF" },
  { id: "docx", label: "DOCX" },
  { id: "odt", label: "ODT" },
  { id: "xlsx", label: "XLSX" },
  { id: "pptx", label: "PPTX" },
  { id: "odp", label: "ODP" },
  { id: "ods", label: "ODS" },
  { id: "markdown", label: "Markdown" },
  { id: "html", label: "HTML" },
  { id: "csv", label: "CSV" },
  { id: "text", label: "Text" },
] as const;

export default function ExportPreviewModal() {
  const { palette, scaled, lineHeightFor, borderWidth } = useTheme();
  const { client, activeDoc } = useEngine();
  const [format, setFormat] = useState<string>(
    activeDoc?.kind === "spreadsheet"
      ? "xlsx"
      : activeDoc?.kind === "presentation"
        ? "pptx"
        : "docx",
  );
  const [preview, setPreview] = useState<ExportPreview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let alive = true;
    setError(null);
    client
      .previewExport(format)
      .then((res) => {
        if (alive) setPreview(res);
      })
      .catch((err) => {
        if (alive) {
          setPreview(null);
          setError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      alive = false;
    };
  }, [client, format]);

  const deliverExport = async () => {
    if (!preview?.deliverable || busy) return;
    setBusy(true);
    try {
      const res = await client.exportDocument(format);
      if (typeof res.error === "string") {
        Alert.alert("Export refused", res.error);
        return;
      }
      const ext = format === "markdown" ? "md" : format === "text" ? "txt" : format;
      const path = `${FileSystem.cacheDirectory ?? ""}export.${ext}`;
      if (Array.isArray(res.bytes)) {
        const bytes = res.bytes as number[];
        let binary = "";
        for (let i = 0; i < bytes.length; i++) binary += String.fromCharCode(bytes[i]);
        await FileSystem.writeAsStringAsync(path, btoa(binary), {
          encoding: FileSystem.EncodingType.Base64,
        });
      } else {
        await FileSystem.writeAsStringAsync(path, String(res.content ?? ""), {
          encoding: FileSystem.EncodingType.UTF8,
        });
      }
      if (await Sharing.isAvailableAsync()) {
        await Sharing.shareAsync(path);
      } else {
        Alert.alert("Export ready", `Wrote ${path}`);
      }
    } catch (err) {
      Alert.alert("Export failed", err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <ScrollView
      style={[styles.screen, { backgroundColor: palette.window }]}
      contentContainerStyle={styles.content}
    >
      <Text
        accessibilityRole="header"
        style={[styles.heading, { color: palette.text, fontSize: scaled(20) }]}
      >
        Pre-Flight Fidelity Check
      </Text>
      <Text
        style={[
          styles.subtitle,
          { color: palette.textMuted, fontSize: scaled(13.5), lineHeight: lineHeightFor(13.5) },
        ]}
      >
        IronDocuments runs preview_export before generating bytes so you never silently lose
        formulas, citations, or block structure.
      </Text>

      <View
        style={styles.formatRow}
        accessibilityRole="radiogroup"
        accessibilityLabel="Export target format"
      >
        {FORMATS.map((f) => {
          const active = format === f.id;
          return (
            <Pressable
              key={f.id}
              accessibilityRole="radio"
              accessibilityState={{ selected: active }}
              accessibilityLabel={`Export as ${f.label}`}
              onPress={() => setFormat(f.id)}
              style={[
                styles.formatChip,
                {
                  backgroundColor: active ? palette.accent : palette.surface,
                  borderColor: active ? palette.accent : palette.border,
                  borderWidth,
                },
              ]}
            >
              <Text
                style={[
                  styles.formatText,
                  { color: active ? palette.accentText : palette.text, fontSize: scaled(13.5) },
                ]}
              >
                {active ? "✓ " : ""}
                {f.label}
              </Text>
            </Pressable>
          );
        })}
      </View>

      {error ? (
        <View
          accessibilityRole="alert"
          accessibilityLiveRegion="assertive"
          style={[
            styles.errorBox,
            { backgroundColor: palette.dangerBg, borderColor: palette.danger, borderWidth },
          ]}
        >
          <Text style={[styles.errorText, { color: palette.danger, fontSize: scaled(13.5) }]}>
            [!] {error}
          </Text>
        </View>
      ) : null}

      {preview ? (
        <ExportLossList losses={preview.losses ?? []} deliverable={preview.deliverable} />
      ) : null}

      <Pressable
        accessibilityRole="button"
        accessibilityLabel={`Share ${format.toUpperCase()} copy`}
        accessibilityState={{ disabled: !preview?.deliverable || busy }}
        onPress={() => void deliverExport()}
        disabled={!preview?.deliverable || busy}
        style={[
          styles.deliverBtn,
          { backgroundColor: preview?.deliverable ? palette.success : palette.disabled },
        ]}
      >
        <Text
          style={[
            styles.deliverBtnText,
            {
              color: preview?.deliverable ? palette.successText : palette.text,
              fontSize: scaled(15),
            },
          ]}
        >
          {busy ? "Generating…" : `Share ${format.toUpperCase()} Copy`}
        </Text>
      </Pressable>
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  content: { padding: SPACING.lg, gap: SPACING.md, paddingBottom: SPACING.xxl },
  heading: { fontSize: 19, fontWeight: "800" },
  subtitle: { fontSize: 13.5, lineHeight: 19 },
  formatRow: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  formatChip: {
    borderWidth: 1,
    borderRadius: RADII.pill,
    paddingHorizontal: 12,
    paddingVertical: 7,
  },
  formatText: { fontSize: 13, fontWeight: "700" },
  errorBox: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    padding: SPACING.md,
  },
  errorText: { fontSize: 13, fontWeight: "600" },
  deliverBtn: {
    borderRadius: RADII.sm,
    paddingVertical: 14,
    alignItems: "center",
    marginTop: SPACING.sm,
  },
  deliverBtnText: { color: "#ffffff", fontSize: 15, fontWeight: "700" },
});
