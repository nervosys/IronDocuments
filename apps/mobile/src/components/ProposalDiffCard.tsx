// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useMemo, useState } from "react";
import { Pressable, StyleSheet, Text, TextInput, View } from "react-native";
import * as Haptics from "expo-haptics";
import { ProposalView, RebaseCheck } from "../engine/transport";
import { RADII, SPACING } from "../theme/palettes";
import { useTheme } from "../theme/ThemeProvider";

const QUICK_REASONS = ["Needs citation", "Out of scope", "Rebase required"] as const;

interface ProposalDiffCardProps {
  proposal: ProposalView;
  onAccept: (
    proposal: ProposalView,
    selectedCommands?: number[],
    rebasedRevision?: unknown,
  ) => Promise<void>;
  onReject: (proposal: ProposalView, reason: string) => Promise<void>;
  onRepreviewStale?: (proposal: ProposalView) => Promise<RebaseCheck>;
}

function summarizeCommand(cmd: Record<string, unknown>, index: number): string {
  const kind = typeof cmd.command === "string" ? cmd.command.replaceAll("_", " ") : "edit";
  return `${index + 1}. ${kind}`;
}

export function ProposalDiffCard({
  proposal,
  onAccept,
  onReject,
  onRepreviewStale,
}: ProposalDiffCardProps) {
  const { palette, scaled, borderWidth } = useTheme();
  const label = `${proposal.id.counter}:${proposal.id.actor}`;
  const cmds = proposal.commands ?? [];

  const [selected, setSelected] = useState<number[]>(() => cmds.map((_, idx) => idx));
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [rebaseCheck, setRebaseCheck] = useState<RebaseCheck | null>(null);

  const isPending = proposal.state === "pending";
  const allChecked = selected.length === cmds.length;

  const badgeColors = useMemo(() => {
    if (proposal.state === "pending") return { bg: palette.warnBg, ink: palette.warn };
    if (proposal.state === "accepted") return { bg: palette.successBg, ink: palette.success };
    if (proposal.state === "rejected") return { bg: palette.dangerBg, ink: palette.danger };
    return { bg: palette.panel, ink: palette.textMuted };
  }, [palette, proposal.state]);

  const toggleIndex = (idx: number) => {
    setSelected((prev) =>
      prev.includes(idx) ? prev.filter((item) => item !== idx) : [...prev, idx].sort((a, b) => a - b),
    );
  };

  const handleAccept = async () => {
    if (!isPending || busy || (cmds.length > 1 && selected.length === 0)) return;
    setBusy(true);
    try {
      await Haptics.notificationAsync(Haptics.NotificationFeedbackType.Success).catch(() => {});
      const subset = cmds.length > 1 && !allChecked ? selected : undefined;
      await onAccept(proposal, subset);
    } finally {
      setBusy(false);
    }
  };

  const handleReject = async (why: string) => {
    if (busy) return;
    const trimmed = why.trim();
    if (!trimmed) return;
    setBusy(true);
    try {
      await Haptics.notificationAsync(Haptics.NotificationFeedbackType.Warning).catch(() => {});
      await onReject(proposal, trimmed);
      setReason("");
    } finally {
      setBusy(false);
    }
  };

  return (
    <View
      style={[
        styles.card,
        {
          backgroundColor: palette.surface,
          borderColor: palette.border,
          borderLeftColor: badgeColors.ink,
        },
      ]}
    >
      <View style={styles.header}>
        <View style={{ flex: 1 }}>
          <Text style={[styles.proposer, { color: palette.text }]}>
            {proposal.proposer_name}
            {proposal.proposer_is_agent ? " (agent)" : ""}
          </Text>
          <Text style={[styles.proposalId, { color: palette.textMuted }]}>Proposal {label}</Text>
        </View>
        <View style={[styles.statePill, { backgroundColor: badgeColors.bg }]}>
          <Text style={[styles.stateText, { color: badgeColors.ink }]}>
            {proposal.state.toUpperCase()}
          </Text>
        </View>
      </View>

      <View
        style={[
          styles.rationaleBox,
          { backgroundColor: palette.panel, borderColor: palette.border },
        ]}
      >
        <Text style={[styles.rationaleText, { color: palette.text }]}>
          {proposal.rationale || "No rationale provided."}
        </Text>
      </View>

      {isPending && cmds.length > 1 ? (
        <View style={styles.hunkList}>
          <Text style={[styles.hunkHeading, { color: palette.textMuted }]}>
            SELECTIVE HUNKS ({selected.length}/{cmds.length})
          </Text>
          {cmds.map((cmd, idx) => {
            const checked = selected.includes(idx);
            return (
              <Pressable
                key={idx}
                accessibilityRole="checkbox"
                accessibilityState={{ checked }}
                accessibilityLabel={`Command ${idx + 1}: ${summarizeCommand(cmd, idx)}`}
                onPress={() => toggleIndex(idx)}
                style={[
                  styles.hunkRow,
                  {
                    minHeight: 48,
                    backgroundColor: checked ? palette.selection : palette.panel,
                    borderColor: checked ? palette.accent : palette.border,
                    borderWidth,
                  },
                ]}
              >
                <Text style={[styles.checkbox, { color: palette.accentInk, fontSize: scaled(16) }]}>
                  {checked ? "☑" : "☐"}
                </Text>
                <Text style={[styles.hunkLabel, { color: palette.text, fontSize: scaled(13.5) }]}>
                  {summarizeCommand(cmd, idx)}
                </Text>
              </Pressable>
            );
          })}
        </View>
      ) : null}

      {isPending || proposal.state === "stale" ? (
        <View style={styles.controls}>
          <Pressable
            accessibilityRole="button"
            accessibilityLabel={
              cmds.length > 1 && !allChecked
                ? `Accept ${selected.length} of ${cmds.length} commands in proposal ${label}`
                : `Accept proposal ${label}`
            }
            accessibilityState={{
              disabled: !isPending || busy || (cmds.length > 1 && selected.length === 0),
            }}
            onPress={() => void handleAccept()}
            disabled={!isPending || busy || (cmds.length > 1 && selected.length === 0)}
            style={[
              styles.acceptBtn,
              {
                minHeight: 48,
                justifyContent: "center",
                backgroundColor:
                  !isPending || (cmds.length > 1 && selected.length === 0)
                    ? palette.disabled
                    : palette.success,
              },
            ]}
          >
            <Text
              style={[
                styles.acceptBtnText,
                {
                  color:
                    !isPending || (cmds.length > 1 && selected.length === 0)
                      ? palette.text
                      : palette.successText,
                  fontSize: scaled(14),
                },
              ]}
            >
              {cmds.length > 1 && !allChecked
                ? `Accept ${selected.length}/${cmds.length} Hunks`
                : `Accept Proposal ${label}`}
            </Text>
          </Pressable>

          {proposal.state === "stale" && onRepreviewStale ? (
            <View style={styles.rebaseWrap}>
              <Pressable
                onPress={async () => {
                  if (busy) return;
                  setBusy(true);
                  try {
                    const check = await onRepreviewStale(proposal);
                    setRebaseCheck(check);
                  } finally {
                    setBusy(false);
                  }
                }}
                style={[
                  styles.repreviewBtn,
                  { backgroundColor: palette.panel, borderColor: palette.accent },
                ]}
              >
                <Text style={[styles.repreviewBtnText, { color: palette.accentInk }]}>
                  Re-preview against current revision
                </Text>
              </Pressable>

              {rebaseCheck ? (
                <View
                  style={[
                    styles.rebaseBox,
                    {
                      backgroundColor: rebaseCheck.disjoint ? palette.successBg : palette.warnBg,
                      borderColor: rebaseCheck.disjoint ? palette.success : palette.warn,
                    },
                  ]}
                >
                  <Text
                    style={[
                      styles.rebaseStatus,
                      { color: rebaseCheck.disjoint ? palette.success : palette.warn },
                    ]}
                  >
                    {rebaseCheck.disjoint
                      ? "Disjoint intervening edits — safe to review and accept."
                      : `Overlapping edits (${rebaseCheck.conflicting_transactions.length} tx) — review carefully.`}
                  </Text>
                  {!rebaseCheck.refusal ? (
                    <Pressable
                      accessibilityRole="button"
                      accessibilityLabel={`Accept re-previewed proposal ${label}`}
                      onPress={async () => {
                        setBusy(true);
                        try {
                          await onAccept(proposal, undefined, rebaseCheck.current_revision);
                        } finally {
                          setBusy(false);
                        }
                      }}
                      style={[
                        styles.acceptBtn,
                        { minHeight: 48, justifyContent: "center", backgroundColor: palette.success, marginTop: 8 },
                      ]}
                    >
                      <Text
                        style={[
                          styles.acceptBtnText,
                          { color: palette.successText, fontSize: scaled(14) },
                        ]}
                      >
                        Accept Re-previewed {label}
                      </Text>
                    </Pressable>
                  ) : (
                    <Text style={{ color: palette.danger, fontSize: 12.5, marginTop: 4 }}>
                      {rebaseCheck.refusal}
                    </Text>
                  )}
                </View>
              ) : null}
            </View>
          ) : null}

          <View style={styles.quickRow}>
            {QUICK_REASONS.map((chip) => (
              <Pressable
                key={chip}
                onPress={() => void handleReject(chip)}
                style={[
                  styles.chipBtn,
                  { backgroundColor: palette.panel, borderColor: palette.border },
                ]}
              >
                <Text style={[styles.chipText, { color: palette.danger }]}>{chip}</Text>
              </Pressable>
            ))}
          </View>

          <View style={styles.rejectRow}>
            <TextInput
              value={reason}
              onChangeText={setReason}
              placeholder="Custom rejection reason…"
              placeholderTextColor={palette.textMuted}
              style={[
                styles.reasonInput,
                {
                  backgroundColor: palette.raised,
                  borderColor: palette.border,
                  color: palette.text,
                },
              ]}
            />
            <Pressable
              onPress={() => void handleReject(reason)}
              disabled={!reason.trim() || busy}
              style={[
                styles.rejectBtn,
                { backgroundColor: reason.trim() ? palette.danger : palette.disabled },
              ]}
            >
              <Text style={styles.rejectBtnText}>Reject</Text>
            </Pressable>
          </View>
        </View>
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create({
  card: {
    borderRadius: RADII.md,
    borderWidth: 1,
    borderLeftWidth: 4,
    padding: SPACING.lg,
    marginBottom: SPACING.md,
  },
  header: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    marginBottom: SPACING.sm,
  },
  proposer: {
    fontSize: 15,
    fontWeight: "700",
  },
  proposalId: {
    fontSize: 12,
    marginTop: 2,
  },
  statePill: {
    paddingHorizontal: 10,
    paddingVertical: 4,
    borderRadius: RADII.pill,
  },
  stateText: {
    fontSize: 11,
    fontWeight: "700",
    letterSpacing: 0.4,
  },
  rationaleBox: {
    borderRadius: RADII.sm,
    borderWidth: 1,
    padding: SPACING.md,
    marginBottom: SPACING.md,
  },
  rationaleText: {
    fontSize: 13.5,
    lineHeight: 19,
  },
  hunkList: {
    marginBottom: SPACING.md,
    gap: 6,
  },
  hunkHeading: {
    fontSize: 11,
    fontWeight: "700",
    letterSpacing: 0.5,
    marginBottom: 4,
  },
  hunkRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    paddingHorizontal: 10,
    paddingVertical: 8,
    borderRadius: RADII.sm,
    borderWidth: 1,
  },
  checkbox: {
    fontSize: 16,
    fontWeight: "700",
  },
  hunkLabel: {
    fontSize: 13.5,
    fontWeight: "500",
  },
  controls: {
    gap: SPACING.sm,
  },
  acceptBtn: {
    borderRadius: RADII.sm,
    paddingVertical: 12,
    alignItems: "center",
  },
  acceptBtnText: {
    color: "#ffffff",
    fontSize: 14,
    fontWeight: "700",
  },
  quickRow: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: 6,
  },
  chipBtn: {
    borderWidth: 1,
    borderRadius: RADII.pill,
    paddingHorizontal: 10,
    paddingVertical: 6,
  },
  chipText: {
    fontSize: 12,
    fontWeight: "600",
  },
  rejectRow: {
    flexDirection: "row",
    gap: 8,
    alignItems: "center",
  },
  reasonInput: {
    flex: 1,
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: 10,
    paddingVertical: 8,
    fontSize: 13.5,
  },
  rejectBtn: {
    borderRadius: RADII.sm,
    paddingHorizontal: 14,
    paddingVertical: 10,
  },
  rejectBtnText: {
    color: "#ffffff",
    fontSize: 13,
    fontWeight: "700",
  },
  rebaseWrap: {
    gap: 8,
  },
  repreviewBtn: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingVertical: 10,
    alignItems: "center",
  },
  repreviewBtnText: {
    fontSize: 13.5,
    fontWeight: "700",
  },
  rebaseBox: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    padding: SPACING.md,
  },
  rebaseStatus: {
    fontSize: 12.5,
    fontWeight: "700",
  },
});
