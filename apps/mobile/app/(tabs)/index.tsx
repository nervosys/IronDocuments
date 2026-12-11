// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useMemo, useState } from "react";
import { Alert, Pressable, ScrollView, StyleSheet, Text, View } from "react-native";
import { useRouter } from "expo-router";
import * as DocumentPicker from "expo-document-picker";
import * as FileSystem from "expo-file-system";
import { TemplateCard } from "@/components/TemplateCard";
import { useEngine } from "@/engine/EngineProvider";
import { TemplateSpec } from "@/engine/transport";
import { RADII, SPACING } from "@/theme/palettes";
import { useTheme } from "@/theme/ThemeProvider";

const CATEGORIES = [
  { id: "all", label: "All" },
  { id: "document", label: "Documents" },
  { id: "spreadsheet", label: "Spreadsheets" },
  { id: "presentation", label: "Presentations" },
  { id: "notebook", label: "Notebooks" },
] as const;

type CategoryId = (typeof CATEGORIES)[number]["id"];

export default function HomeScreen() {
  const { palette, scaled, lineHeightFor, borderWidth } = useTheme();
  const { client, ready, templates, activeDoc, setActiveDoc, refreshState } = useEngine();
  const router = useRouter();
  const [category, setCategory] = useState<CategoryId>("all");

  const filtered = useMemo(
    () => (category === "all" ? templates : templates.filter((t) => t.kind === category)),
    [templates, category],
  );

  const openPickedFile = async () => {
    try {
      const result = await DocumentPicker.getDocumentAsync({ copyToCacheDirectory: true });
      if (result.canceled || !result.assets?.[0]) return;
      const asset = result.assets[0];
      const base64 = await FileSystem.readAsStringAsync(asset.uri, {
        encoding: FileSystem.EncodingType.Base64,
      });
      const binary = atob(base64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
      const info = await client.openBytes(bytes, asset.name);
      if (typeof info.error === "string") {
        Alert.alert("Could not open file", info.error);
        return;
      }
      setActiveDoc({
        id: "active",
        title: String(info.title || asset.name || "Document"),
        kind: info.format === "xlsx" || info.format === "ods" || info.format === "csv" ? "spreadsheet" : "document",
        format: String(info.format || "adf"),
        pages: Number(info.pages || 1),
        dirty: false,
      });
      await refreshState();
      router.push("/doc/active");
    } catch (err) {
      Alert.alert("Open failed", err instanceof Error ? err.message : String(err));
    }
  };

  const launchBlank = async (kind: "document" | "spreadsheet") => {
    try {
      const res = await client.createBlank(kind);
      setActiveDoc({
        id: "active",
        title: String(res.title || (kind === "spreadsheet" ? "Untitled Workbook" : "Untitled Document")),
        kind,
        format: "adf",
        pages: Number(res.pages || 1),
        dirty: true,
      });
      await refreshState();
      router.push("/doc/active");
    } catch (err) {
      Alert.alert("Could not create document", err instanceof Error ? err.message : String(err));
    }
  };

  const openTemplate = (template: TemplateSpec) => {
    router.push({ pathname: "/template/[id]", params: { id: template.id } });
  };

  return (
    <ScrollView
      style={[styles.screen, { backgroundColor: palette.window }]}
      contentContainerStyle={styles.content}
    >
      <View
        style={[
          styles.hero,
          { backgroundColor: palette.surface, borderColor: palette.border, borderWidth },
        ]}
      >
        <Text
          accessibilityLiveRegion="polite"
          style={[styles.eyebrow, { color: palette.accentInk, fontSize: scaled(11.5) }]}
        >
          AGENT-NATIVE ADF STUDIO · {ready ? "LOCAL WASM READY" : "BOOTING ENGINE…"}
        </Text>
        <Text
          accessibilityRole="header"
          style={[styles.heroTitle, { color: palette.text, fontSize: scaled(22) }]}
        >
          Deterministic documents, anywhere
        </Text>
        <Text
          style={[
            styles.heroCopy,
            { color: palette.textMuted, fontSize: scaled(14), lineHeight: lineHeightFor(14) },
          ]}
        >
          Inspect provenance, review agent proposals hunk-by-hunk, and launch structured templates —
          offline in Expo Go.
        </Text>
        <View style={styles.heroActions}>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Open file from device"
            onPress={() => void openPickedFile()}
            style={[styles.primaryBtn, { backgroundColor: palette.accent }]}
          >
            <Text style={[styles.primaryBtnText, { color: palette.accentText, fontSize: scaled(14) }]}>
              Open file…
            </Text>
          </Pressable>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Create blank document"
            onPress={() => void launchBlank("document")}
            style={[
              styles.secondaryBtn,
              { backgroundColor: palette.panel, borderColor: palette.border, borderWidth },
            ]}
          >
            <Text style={[styles.secondaryBtnText, { color: palette.text, fontSize: scaled(13.5) }]}>
              Blank doc
            </Text>
          </Pressable>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel="Create blank spreadsheet"
            onPress={() => void launchBlank("spreadsheet")}
            style={[
              styles.secondaryBtn,
              { backgroundColor: palette.panel, borderColor: palette.border, borderWidth },
            ]}
          >
            <Text style={[styles.secondaryBtnText, { color: palette.text, fontSize: scaled(13.5) }]}>
              Blank sheet
            </Text>
          </Pressable>
        </View>
      </View>

      {activeDoc ? (
        <Pressable
          accessibilityRole="button"
          accessibilityLabel={`Resume ${activeDoc.title}, ${activeDoc.format}${activeDoc.dirty ? ", unsaved changes" : ""}`}
          onPress={() => router.push("/doc/active")}
          style={[
            styles.activeCard,
            { backgroundColor: palette.selection, borderColor: palette.accent, borderWidth },
          ]}
        >
          <View style={{ flex: 1 }}>
            <Text style={[styles.activeEyebrow, { color: palette.accentInk, fontSize: scaled(11.5) }]}>
              CURRENTLY OPEN · {activeDoc.format.toUpperCase()}
              {activeDoc.dirty ? " · UNSAVED" : ""}
            </Text>
            <Text style={[styles.activeTitle, { color: palette.text, fontSize: scaled(16) }]}>
              {activeDoc.title}
            </Text>
          </View>
          <Text style={[styles.activeCta, { color: palette.accentInk, fontSize: scaled(14) }]}>
            Resume →
          </Text>
        </Pressable>
      ) : null}

      <Text
        accessibilityRole="header"
        style={[styles.sectionTitle, { color: palette.text, fontSize: scaled(17) }]}
      >
        Agentic Template Gallery
      </Text>
      <ScrollView
        horizontal
        showsHorizontalScrollIndicator={false}
        style={styles.chipBar}
        accessibilityRole="tablist"
        accessibilityLabel="Filter templates by document type"
      >
        {CATEGORIES.map((cat) => {
          const selected = category === cat.id;
          return (
            <Pressable
              key={cat.id}
              accessibilityRole="tab"
              accessibilityState={{ selected }}
              accessibilityLabel={`${cat.label} templates`}
              onPress={() => setCategory(cat.id)}
              style={[
                styles.chip,
                {
                  backgroundColor: selected ? palette.accent : palette.surface,
                  borderColor: selected ? palette.accent : palette.border,
                  borderWidth,
                },
              ]}
            >
              <Text
                style={[
                  styles.chipText,
                  { color: selected ? palette.accentText : palette.text, fontSize: scaled(13.5) },
                ]}
              >
                {selected ? "✓ " : ""}
                {cat.label}
              </Text>
            </Pressable>
          );
        })}
      </ScrollView>

      {filtered.map((template) => (
        <TemplateCard key={template.id} template={template} onPress={openTemplate} />
      ))}
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  content: { padding: SPACING.lg, paddingBottom: SPACING.xxl },
  hero: {
    borderRadius: RADII.lg,
    borderWidth: 1,
    padding: SPACING.xl,
    marginBottom: SPACING.lg,
  },
  eyebrow: {
    fontSize: 11,
    fontWeight: "700",
    letterSpacing: 0.6,
    marginBottom: 6,
  },
  heroTitle: {
    fontSize: 22,
    fontWeight: "800",
    letterSpacing: -0.4,
    marginBottom: 6,
  },
  heroCopy: {
    fontSize: 14,
    lineHeight: 20,
    marginBottom: SPACING.lg,
  },
  heroActions: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: SPACING.sm,
  },
  primaryBtn: {
    minHeight: 48,
    justifyContent: "center",
    paddingHorizontal: 16,
    paddingVertical: 11,
    borderRadius: RADII.sm,
  },
  primaryBtnText: {
    fontSize: 14,
    fontWeight: "700",
  },
  secondaryBtn: {
    minHeight: 48,
    justifyContent: "center",
    paddingHorizontal: 14,
    paddingVertical: 11,
    borderRadius: RADII.sm,
    borderWidth: 1,
  },
  secondaryBtnText: {
    fontSize: 13.5,
    fontWeight: "600",
  },
  activeCard: {
    borderRadius: RADII.md,
    borderWidth: 1,
    padding: SPACING.lg,
    marginBottom: SPACING.lg,
    flexDirection: "row",
    justifyContent: "space-between",
    alignItems: "center",
  },
  activeEyebrow: {
    fontSize: 11,
    fontWeight: "700",
    letterSpacing: 0.4,
  },
  activeTitle: {
    fontSize: 16,
    fontWeight: "700",
    marginTop: 2,
  },
  activeCta: {
    fontSize: 13.5,
    fontWeight: "700",
  },
  sectionTitle: {
    fontSize: 17,
    fontWeight: "700",
    letterSpacing: -0.2,
    marginBottom: SPACING.sm,
  },
  chipBar: {
    marginBottom: SPACING.md,
  },
  chip: {
    borderWidth: 1,
    borderRadius: RADII.pill,
    paddingHorizontal: 14,
    paddingVertical: 7,
    marginRight: SPACING.sm,
  },
  chipText: {
    fontSize: 13,
    fontWeight: "600",
  },
});
