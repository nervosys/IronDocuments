// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useMemo, useState } from "react";
import { Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { CellRegionWindow } from "../engine/transport";
import { RADII, SPACING } from "../theme/palettes";
import { useTheme } from "../theme/ThemeProvider";

interface SheetGridProps {
  windowData: CellRegionWindow | null;
  onCommitCell?: (row: number, column: number, value: string) => Promise<void>;
}

function colLetter(index: number): string {
  let n = index;
  let out = "";
  do {
    out = String.fromCharCode(65 + (n % 26)) + out;
    n = Math.floor(n / 26) - 1;
  } while (n >= 0);
  return out;
}

export function SheetGrid({ windowData, onCommitCell }: SheetGridProps) {
  const { palette, scaled, borderWidth } = useTheme();
  const [active, setActive] = useState<{ row: number; col: number }>({ row: 0, col: 0 });
  const [formulaText, setFormulaText] = useState("");

  const cellMap = useMemo(() => {
    const map = new Map<string, { display: string; formula?: string | null }>();
    for (const c of windowData?.cells ?? []) {
      map.set(`${c.row}:${c.column}`, { display: c.display, formula: c.formula });
    }
    return map;
  }, [windowData]);

  const rows = Array.from({ length: 12 }, (_, r) => r);
  const cols = Array.from({ length: 6 }, (_, c) => c);

  const selectCell = (row: number, col: number) => {
    setActive({ row, col });
    const cell = cellMap.get(`${row}:${col}`);
    setFormulaText(cell?.formula ?? cell?.display ?? "");
  };

  return (
    <View style={[styles.container, { backgroundColor: palette.window }]}>
      <View
        style={[
          styles.formulaBar,
          { backgroundColor: palette.surface, borderBottomColor: palette.border },
        ]}
      >
        <View style={[styles.addressPill, { backgroundColor: palette.selection }]}>
          <Text style={[styles.addressText, { color: palette.accentInk }]}>
            {colLetter(active.col)}
            {active.row + 1}
          </Text>
        </View>
        <Text style={[styles.fxLabel, { color: palette.textMuted }]}>fx</Text>
        <TextInput
          accessibilityLabel={`Formula or value for cell ${colLetter(active.col)}${active.row + 1}`}
          value={formulaText}
          onChangeText={setFormulaText}
          placeholder="Enter value or =SUM(A1:A5)"
          placeholderTextColor={palette.textMuted}
          style={[styles.formulaInput, { color: palette.text, fontSize: scaled(14) }]}
        />
        {onCommitCell ? (
          <Pressable
            accessibilityRole="button"
            accessibilityLabel={`Set value for cell ${colLetter(active.col)}${active.row + 1}`}
            onPress={() => void onCommitCell(active.row, active.col, formulaText)}
            style={[styles.commitBtn, { minHeight: 44, justifyContent: "center", backgroundColor: palette.accent }]}
          >
            <Text style={[styles.commitText, { color: palette.accentText, fontSize: scaled(13.5) }]}>
              Set
            </Text>
          </Pressable>
        ) : null}
      </View>

      <ScrollView horizontal>
        <ScrollView>
          <View>
            <View style={styles.row}>
              <View
                style={[
                  styles.cornerCell,
                  { backgroundColor: palette.panel, borderColor: palette.border },
                ]}
              />
              {cols.map((c) => (
                <View
                  key={c}
                  style={[
                    styles.headerCell,
                    { backgroundColor: palette.panel, borderColor: palette.border },
                  ]}
                >
                  <Text style={[styles.headerText, { color: palette.textMuted }]}>
                    {colLetter(c)}
                  </Text>
                </View>
              ))}
            </View>

            {rows.map((r) => (
              <View key={r} style={styles.row}>
                <View
                  style={[
                    styles.rowHeader,
                    { backgroundColor: palette.panel, borderColor: palette.border },
                  ]}
                >
                  <Text style={[styles.headerText, { color: palette.textMuted }]}>{r + 1}</Text>
                </View>
                {cols.map((c) => {
                  const selected = active.row === r && active.col === c;
                  const cell = cellMap.get(`${r}:${c}`);
                  return (
                    <Pressable
                      key={c}
                      accessibilityRole="button"
                      accessibilityState={{ selected }}
                      accessibilityLabel={`Cell ${colLetter(c)}${r + 1}, ${cell?.display ? cell.display : "empty"}${cell?.formula ? `, formula ${cell.formula}` : ""}`}
                      onPress={() => selectCell(r, c)}
                      style={[
                        styles.dataCell,
                        {
                          minHeight: 44,
                          backgroundColor: selected ? palette.selection : palette.surface,
                          borderColor: selected ? palette.accent : palette.border,
                          borderWidth: selected ? 2 : borderWidth,
                        },
                      ]}
                    >
                      <Text
                        style={[styles.cellText, { color: palette.text, fontSize: scaled(13.5) }]}
                        numberOfLines={1}
                      >
                        {cell?.display ?? ""}
                      </Text>
                    </Pressable>
                  );
                })}
              </View>
            ))}
          </View>
        </ScrollView>
      </ScrollView>
    </View>
  );
}

const styles = StyleSheet.create({
  container: { flex: 1 },
  formulaBar: {
    flexDirection: "row",
    alignItems: "center",
    gap: SPACING.sm,
    paddingHorizontal: SPACING.md,
    paddingVertical: SPACING.sm,
    borderBottomWidth: 1,
  },
  addressPill: {
    paddingHorizontal: 10,
    paddingVertical: 4,
    borderRadius: RADII.sm,
  },
  addressText: {
    fontSize: 12.5,
    fontWeight: "700",
  },
  fxLabel: {
    fontSize: 13,
    fontWeight: "700",
    fontStyle: "italic",
  },
  formulaInput: {
    flex: 1,
    fontSize: 13.5,
    paddingVertical: 4,
  },
  commitBtn: {
    paddingHorizontal: 12,
    paddingVertical: 6,
    borderRadius: RADII.sm,
  },
  commitText: {
    fontSize: 12.5,
    fontWeight: "700",
  },
  row: { flexDirection: "row" },
  cornerCell: { width: 40, height: 32, borderWidth: 0.5 },
  headerCell: {
    width: 108,
    height: 32,
    borderWidth: 0.5,
    alignItems: "center",
    justifyContent: "center",
  },
  rowHeader: {
    width: 40,
    height: 38,
    borderWidth: 0.5,
    alignItems: "center",
    justifyContent: "center",
  },
  headerText: { fontSize: 12, fontWeight: "600" },
  dataCell: {
    width: 108,
    height: 38,
    borderWidth: 0.5,
    justifyContent: "center",
    paddingHorizontal: 8,
  },
  cellText: { fontSize: 13 },
});
