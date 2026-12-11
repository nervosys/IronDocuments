// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useState } from "react";
import { Pressable, StyleSheet, Text, TextInput, View } from "react-native";
import { CommentAnchor, CommentThread } from "../engine/transport";
import { RADII, SPACING } from "../theme/palettes";
import { useTheme } from "../theme/ThemeProvider";

function anchorLabel(anchor: CommentAnchor): string {
  switch (anchor.anchor_kind) {
    case "block":
      return `Block ${anchor.node.counter}:${anchor.node.actor}`;
    case "cell_range":
      return `Sheet ${anchor.sheet + 1} · R${anchor.range.first_row + 1}C${anchor.range.first_column + 1}`;
    case "pdf_region":
      return `PDF p.${anchor.page}`;
    default:
      return "Document";
  }
}

interface ThreadCardProps {
  thread: CommentThread;
  onReply: (thread: CommentThread, body: string) => Promise<void>;
  onToggleResolved: (thread: CommentThread) => Promise<void>;
}

export function ThreadCard({ thread, onReply, onToggleResolved }: ThreadCardProps) {
  const { palette, scaled, borderWidth } = useTheme();
  const [replyText, setReplyText] = useState("");
  const [busy, setBusy] = useState(false);
  const label = `${thread.id.counter}:${thread.id.actor}`;
  const isResolved = thread.status === "resolved";

  const accentBar =
    thread.status === "open"
      ? palette.accent
      : thread.status === "resolved"
        ? palette.success
        : palette.warn;

  const submitReply = async () => {
    const trimmed = replyText.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    try {
      await onReply(thread, trimmed);
      setReplyText("");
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
          borderLeftColor: accentBar,
        },
      ]}
    >
      <View style={styles.header}>
        <View style={[styles.anchorPill, { backgroundColor: palette.panel, borderColor: palette.border }]}>
          <Text style={[styles.anchorText, { color: palette.text }]}>{anchorLabel(thread.anchor)}</Text>
        </View>
        <Text style={[styles.statusText, { color: accentBar }]}>{thread.status.toUpperCase()}</Text>
      </View>

      {thread.messages.map((msg) => (
        <View
          key={`${msg.id.counter}:${msg.id.actor}`}
          style={[styles.msgBox, { backgroundColor: palette.panel, borderColor: palette.border }]}
        >
          <View style={styles.metaRow}>
            <Text style={[styles.author, { color: palette.text }]}>{msg.author_name}</Text>
            {msg.is_agent ? (
              <Text style={[styles.tag, { color: palette.accentInk }]}>agent</Text>
            ) : null}
            {msg.untrusted_data ? (
              <Text style={[styles.tag, { color: palette.warn }]}>untrusted data</Text>
            ) : null}
          </View>
          <Text style={[styles.body, { color: palette.text }]}>{msg.body}</Text>
          {msg.mentions.length > 0 ? (
            <View style={styles.mentionRow}>
              {msg.mentions.map((m) => (
                <Text
                  key={m}
                  style={[
                    styles.mentionChip,
                    { backgroundColor: palette.selection, color: palette.accentInk },
                  ]}
                >
                  @{m}
                </Text>
              ))}
            </View>
          ) : null}
        </View>
      ))}

      <View style={styles.actions}>
        <TextInput
          accessibilityLabel={`Reply to comment thread ${label}`}
          value={replyText}
          onChangeText={setReplyText}
          placeholder={`Reply to ${label} or @mention…`}
          placeholderTextColor={palette.textMuted}
          style={[
            styles.replyInput,
            {
              minHeight: 48,
              backgroundColor: palette.raised,
              borderColor: palette.border,
              borderWidth,
              color: palette.text,
              fontSize: scaled(14),
            },
          ]}
        />
        <Pressable
          accessibilityRole="button"
          accessibilityLabel={`Send reply to thread ${label}`}
          accessibilityState={{ disabled: !replyText.trim() || busy }}
          onPress={() => void submitReply()}
          disabled={!replyText.trim() || busy}
          style={[
            styles.btn,
            {
              minHeight: 48,
              justifyContent: "center",
              backgroundColor: replyText.trim() ? palette.accent : palette.disabled,
            },
          ]}
        >
          <Text
            style={[
              styles.btnText,
              { color: replyText.trim() ? palette.accentText : palette.text, fontSize: scaled(13.5) },
            ]}
          >
            Reply
          </Text>
        </Pressable>
        <Pressable
          accessibilityRole="button"
          accessibilityLabel={isResolved ? `Reopen thread ${label}` : `Resolve thread ${label}`}
          accessibilityState={{ disabled: busy }}
          onPress={() => void onToggleResolved(thread)}
          disabled={busy}
          style={[
            styles.btn,
            {
              minHeight: 48,
              justifyContent: "center",
              backgroundColor: isResolved ? palette.panel : palette.success,
              borderColor: palette.border,
              borderWidth: isResolved ? borderWidth : 0,
            },
          ]}
        >
          <Text
            style={[
              styles.btnText,
              { color: isResolved ? palette.text : palette.successText, fontSize: scaled(13.5) },
            ]}
          >
            {isResolved ? "Reopen" : "Resolve"}
          </Text>
        </Pressable>
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  card: {
    borderRadius: RADII.md,
    borderWidth: 1,
    borderLeftWidth: 4,
    padding: SPACING.md,
    marginBottom: SPACING.md,
    gap: SPACING.sm,
  },
  header: {
    flexDirection: "row",
    justifyContent: "space-between",
    alignItems: "center",
  },
  anchorPill: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: 8,
    paddingVertical: 3,
  },
  anchorText: {
    fontSize: 12,
    fontWeight: "600",
  },
  statusText: {
    fontSize: 11,
    fontWeight: "700",
    letterSpacing: 0.4,
  },
  msgBox: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    padding: SPACING.sm,
    gap: 4,
  },
  metaRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
  },
  author: {
    fontSize: 13,
    fontWeight: "700",
  },
  tag: {
    fontSize: 11,
    fontWeight: "700",
  },
  body: {
    fontSize: 13.5,
    lineHeight: 19,
  },
  mentionRow: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: 6,
    marginTop: 4,
  },
  mentionChip: {
    fontSize: 11.5,
    fontWeight: "700",
    paddingHorizontal: 7,
    paddingVertical: 2,
    borderRadius: RADII.pill,
  },
  actions: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    marginTop: 4,
  },
  replyInput: {
    flex: 1,
    borderWidth: 1,
    borderRadius: RADII.sm,
    paddingHorizontal: 10,
    paddingVertical: 8,
    fontSize: 13,
  },
  btn: {
    borderRadius: RADII.sm,
    paddingHorizontal: 12,
    paddingVertical: 9,
  },
  btnText: {
    fontSize: 12.5,
    fontWeight: "700",
  },
});
