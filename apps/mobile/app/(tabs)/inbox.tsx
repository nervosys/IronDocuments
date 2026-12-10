// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { Alert, ScrollView, StyleSheet, Text, View } from "react-native";
import { ProposalDiffCard } from "@/components/ProposalDiffCard";
import { useEngine } from "@/engine/EngineProvider";
import { ProposalView } from "@/engine/transport";
import { RADII, SPACING } from "@/theme/palettes";
import { useTheme } from "@/theme/ThemeProvider";

export default function InboxScreen() {
  const { palette } = useTheme();
  const { client, proposals, activeDoc, refreshState } = useEngine();

  const handleAccept = async (
    proposal: ProposalView,
    selectedCommands?: number[],
    rebasedRevision?: unknown,
  ) => {
    const res = await client.acceptProposal(proposal.id, selectedCommands, rebasedRevision);
    if (typeof res.error === "string") {
      Alert.alert("Could not accept proposal", res.error);
    }
    await refreshState();
  };

  const handleRepreviewStale = (proposal: ProposalView) =>
    client.repreviewStaleProposal(proposal.id);

  const handleReject = async (proposal: ProposalView, reason: string) => {
    const res = await client.rejectProposal(proposal.id, reason);
    if (typeof res.error === "string") {
      Alert.alert("Could not reject proposal", res.error);
    }
    await refreshState();
  };

  return (
    <ScrollView
      style={[styles.screen, { backgroundColor: palette.window }]}
      contentContainerStyle={styles.content}
    >
      <Text style={[styles.lead, { color: palette.textMuted }]}>
        {activeDoc
          ? `Reviewing proposals for ${activeDoc.title}. Nothing mutates the document until you accept.`
          : "Open a document or launch a template to review staged agent proposals."}
      </Text>

      {proposals.length === 0 ? (
        <View
          style={[
            styles.emptyCard,
            { backgroundColor: palette.surface, borderColor: palette.border },
          ]}
        >
          <Text style={[styles.emptyTitle, { color: palette.text }]}>Inbox clear</Text>
          <Text style={[styles.emptyCopy, { color: palette.textMuted }]}>
            Agent proposals appear here with full rationale, before/after hunks, and selective
            per-command acceptance.
          </Text>
        </View>
      ) : (
        proposals.map((proposal) => (
          <ProposalDiffCard
            key={`${proposal.id.counter}:${proposal.id.actor}`}
            proposal={proposal}
            onAccept={handleAccept}
            onReject={handleReject}
            onRepreviewStale={handleRepreviewStale}
          />
        ))
      )}
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  content: { padding: SPACING.lg, paddingBottom: SPACING.xxl },
  lead: {
    fontSize: 13.5,
    lineHeight: 19,
    marginBottom: SPACING.md,
  },
  emptyCard: {
    borderRadius: RADII.md,
    borderWidth: 1,
    padding: SPACING.xl,
    alignItems: "center",
  },
  emptyTitle: {
    fontSize: 16,
    fontWeight: "700",
    marginBottom: 6,
  },
  emptyCopy: {
    fontSize: 13.5,
    textAlign: "center",
    lineHeight: 19,
  },
});
