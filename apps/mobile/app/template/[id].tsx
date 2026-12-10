// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useMemo, useState } from "react";
import { Alert, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { useLocalSearchParams, useRouter } from "expo-router";
import { useEngine } from "@/engine/EngineProvider";
import { RADII, SPACING } from "@/theme/palettes";
import { useTheme } from "@/theme/ThemeProvider";

export default function TemplateConfigModal() {
  const { id } = useLocalSearchParams<{ id: string }>();
  const { palette } = useTheme();
  const { client, templates, setActiveDoc, refreshState } = useEngine();
  const router = useRouter();

  const spec = useMemo(() => templates.find((t) => t.id === id) ?? templates[0], [templates, id]);
  const [values, setValues] = useState<Record<string, string>>(() => {
    const initial: Record<string, string> = {};
    for (const param of spec?.params ?? []) {
      initial[param.name] = param.default_value ?? "";
    }
    return initial;
  });
  const [busy, setBusy] = useState(false);

  if (!spec) {
    return (
      <View style={[styles.empty, { backgroundColor: palette.window }]}>
        <Text style={{ color: palette.textMuted }}>Loading template metadata…</Text>
      </View>
    );
  }

  const createDocument = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const typedParams: Record<string, string | number> = {};
      for (const param of spec.params) {
        const raw = (values[param.name] ?? "").trim();
        if (!raw) continue;
        if (param.kind === "number") {
          const parsed = Number(raw);
          if (Number.isNaN(parsed)) {
            Alert.alert("Invalid number", `${param.label} must be numeric.`);
            return;
          }
          typedParams[param.name] = parsed;
        } else {
          typedParams[param.name] = raw;
        }
      }
      const res = await client.createFromTemplate(spec.id, typedParams);
      setActiveDoc({
        id: "active",
        title: String(res.title || spec.title),
        kind: spec.kind,
        format: "adf",
        pages: Number(res.pages || 1),
        dirty: true,
      });
      await refreshState();
      router.replace("/doc/active");
    } catch (err) {
      Alert.alert("Template creation failed", err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <ScrollView
      style={[styles.screen, { backgroundColor: palette.window }]}
      contentContainerStyle={styles.content}
    >
      <Text style={[styles.title, { color: palette.text }]}>{spec.title}</Text>
      <Text style={[styles.summary, { color: palette.textMuted }]}>{spec.summary}</Text>

      <View
        style={[
          styles.guidance,
          { backgroundColor: palette.selection, borderColor: palette.accent },
        ]}
      >
        <Text style={[styles.guidanceEyebrow, { color: palette.accentInk }]}>
          AGENT SLOT GUIDANCE
        </Text>
        <Text style={[styles.guidanceCopy, { color: palette.text }]}>{spec.agent_guidance}</Text>
      </View>

      {spec.params.map((param) => (
        <View key={param.name} style={styles.field}>
          <Text style={[styles.label, { color: palette.text }]}>
            {param.label}
            {param.required ? " *" : ""}
          </Text>
          {param.kind === "enum" && param.options && param.options.length > 0 ? (
            <View style={styles.enumRow}>
              {param.options.map((opt) => {
                const chosen = (values[param.name] ?? param.default_value) === opt;
                return (
                  <Pressable
                    key={opt}
                    onPress={() => setValues((prev) => ({ ...prev, [param.name]: opt }))}
                    style={[
                      styles.enumChip,
                      {
                        backgroundColor: chosen ? palette.accent : palette.surface,
                        borderColor: chosen ? palette.accent : palette.border,
                      },
                    ]}
                  >
                    <Text
                      style={[
                        styles.enumText,
                        { color: chosen ? palette.accentText : palette.text },
                      ]}
                    >
                      {opt}
                    </Text>
                  </Pressable>
                );
              })}
            </View>
          ) : (
            <TextInput
              value={values[param.name] ?? ""}
              onChangeText={(text) => setValues((prev) => ({ ...prev, [param.name]: text }))}
              keyboardType={param.kind === "number" ? "numeric" : "default"}
              placeholder={param.default_value ?? param.description ?? ""}
              placeholderTextColor={palette.textMuted}
              style={[
                styles.input,
                {
                  backgroundColor: palette.raised,
                  borderColor: palette.border,
                  color: palette.text,
                },
              ]}
            />
          )}
        </View>
      ))}

      <Pressable
        onPress={() => void createDocument()}
        disabled={busy}
        style={[styles.createBtn, { backgroundColor: palette.accent }]}
      >
        <Text style={[styles.createBtnText, { color: palette.accentText }]}>
          {busy ? "Creating…" : "Create Native ADF Document"}
        </Text>
      </Pressable>
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  empty: { flex: 1, alignItems: "center", justifyContent: "center" },
  content: { padding: SPACING.lg, gap: SPACING.md, paddingBottom: SPACING.xxl },
  title: { fontSize: 20, fontWeight: "800", letterSpacing: -0.3 },
  summary: { fontSize: 14, lineHeight: 20 },
  guidance: {
    borderWidth: 1,
    borderRadius: RADII.md,
    padding: SPACING.md,
    gap: 4,
  },
  guidanceEyebrow: { fontSize: 11, fontWeight: "700", letterSpacing: 0.5 },
  guidanceCopy: { fontSize: 13, lineHeight: 18 },
  field: { gap: 6 },
  label: { fontSize: 13.5, fontWeight: "700" },
  input: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: 12,
    paddingVertical: 10,
    fontSize: 14,
  },
  enumRow: { flexDirection: "row", flexWrap: "wrap", gap: 8 },
  enumChip: {
    borderWidth: 1,
    borderRadius: RADII.pill,
    paddingHorizontal: 12,
    paddingVertical: 7,
  },
  enumText: { fontSize: 13, fontWeight: "600" },
  createBtn: {
    borderRadius: RADII.sm,
    paddingVertical: 14,
    alignItems: "center",
    marginTop: SPACING.sm,
  },
  createBtnText: { fontSize: 15, fontWeight: "700" },
});
