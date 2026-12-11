// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { Pressable, StyleSheet, Text, View } from "react-native";
import { PresenceFrame } from "../engine/companionBridge";
import { RADII, SPACING } from "../theme/palettes";
import { useTheme } from "../theme/ThemeProvider";

interface PresencePillProps {
  frames: PresenceFrame[];
  onCancelAgentTask?: (cancelTokenId: string) => void;
}

export function PresencePill({ frames, onCancelAgentTask }: PresencePillProps) {
  const { palette, scaled, borderWidth } = useTheme();
  if (frames.length === 0) return null;

  const workingAgent = frames.find(
    (f) => f.is_agent && f.status === "working" && typeof f.cancel_token_id === "string",
  );

  return (
    <View style={styles.wrap}>
      <View style={styles.row}>
        {frames.map((frame) => (
          <View
            key={frame.actor_id}
            style={[
              styles.chip,
              {
                backgroundColor: frame.is_agent ? palette.selection : palette.surface,
                borderColor: frame.is_agent ? palette.accent : palette.border,
              },
            ]}
          >
            <View
              style={[
                styles.dot,
                {
                  backgroundColor:
                    frame.status === "working" ? palette.warn : palette.success,
                },
              ]}
            />
            <Text style={[styles.chipText, { color: palette.text }]}>
              {frame.actor_name}
              {frame.is_agent ? " · agent" : ""}
            </Text>
          </View>
        ))}
      </View>

      {workingAgent && workingAgent.cancel_token_id ? (
        <View
          accessibilityRole="alert"
          accessibilityLiveRegion="polite"
          style={[
            styles.workingBar,
            { backgroundColor: palette.warnBg, borderColor: palette.warn, borderWidth },
          ]}
        >
          <Text
            style={[styles.workingText, { color: palette.warn, fontSize: scaled(13) }]}
            numberOfLines={2}
          >
            [▲] {workingAgent.actor_name}: {workingAgent.task || "Working…"}
          </Text>
          {onCancelAgentTask ? (
            <Pressable
              accessibilityRole="button"
              accessibilityLabel={`Cancel ${workingAgent.actor_name} task`}
              onPress={() => onCancelAgentTask(workingAgent.cancel_token_id!)}
              style={[styles.cancelBtn, { minHeight: 44, justifyContent: "center", backgroundColor: palette.danger }]}
            >
              <Text style={[styles.cancelText, { color: palette.dangerText, fontSize: scaled(13) }]}>
                Cancel
              </Text>
            </Pressable>
          ) : null}
        </View>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create({
  wrap: {
    paddingHorizontal: SPACING.md,
    paddingVertical: SPACING.sm,
    gap: SPACING.sm,
  },
  row: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: 6,
  },
  chip: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    borderWidth: 1,
    borderRadius: RADII.pill,
    paddingHorizontal: 10,
    paddingVertical: 4,
  },
  dot: {
    width: 7,
    height: 7,
    borderRadius: 4,
  },
  chipText: {
    fontSize: 12,
    fontWeight: "600",
  },
  workingBar: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: SPACING.sm,
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: SPACING.md,
    paddingVertical: SPACING.sm,
  },
  workingText: {
    flex: 1,
    fontSize: 12.5,
    fontWeight: "700",
  },
  cancelBtn: {
    borderRadius: RADII.sm,
    paddingHorizontal: 10,
    paddingVertical: 5,
  },
  cancelText: {
    color: "#ffffff",
    fontSize: 12,
    fontWeight: "700",
  },
});
