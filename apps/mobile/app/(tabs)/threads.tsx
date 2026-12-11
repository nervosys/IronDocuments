// SPDX-License-Identifier: AGPL-3.0-or-later
import React, { useMemo, useState } from "react";
import { Alert, Pressable, ScrollView, StyleSheet, Text, TextInput, View } from "react-native";
import { ThreadCard } from "@/components/ThreadCard";
import { useEngine } from "@/engine/EngineProvider";
import { CommentThread } from "@/engine/transport";
import { RADII, SPACING } from "@/theme/palettes";
import { useTheme } from "@/theme/ThemeProvider";

const FILTERS = ["all", "open", "resolved", "orphaned"] as const;
type ThreadFilter = (typeof FILTERS)[number];

export default function ThreadsScreen() {
  const { palette, scaled, borderWidth } = useTheme();
  const { client, comments, activeDoc, refreshState } = useEngine();
  const [filter, setFilter] = useState<ThreadFilter>("all");
  const [draft, setDraft] = useState("");

  const visible = useMemo(
    () => (filter === "all" ? comments : comments.filter((t) => t.status === filter)),
    [comments, filter],
  );

  const postComment = async () => {
    const body = draft.trim();
    if (!body) return;
    const res = await client.addComment({ anchor_kind: "document" }, body, true);
    if (typeof res.error === "string") {
      Alert.alert("Could not post comment", res.error);
      return;
    }
    setDraft("");
    await refreshState();
  };

  const handleReply = async (thread: CommentThread, body: string) => {
    const res = await client.replyComment(thread.id, body, true);
    if (typeof res.error === "string") Alert.alert("Reply failed", res.error);
    await refreshState();
  };

  const handleToggle = async (thread: CommentThread) => {
    const res =
      thread.status === "resolved"
        ? await client.reopenComment(thread.id)
        : await client.resolveComment(thread.id);
    if (typeof res.error === "string") Alert.alert("Update failed", res.error);
    await refreshState();
  };

  return (
    <ScrollView
      style={[styles.screen, { backgroundColor: palette.window }]}
      contentContainerStyle={styles.content}
    >
      <View
        style={[
          styles.composer,
          { backgroundColor: palette.surface, borderColor: palette.border },
        ]}
      >
        <Text style={[styles.composerTitle, { color: palette.text }]}>
          New Thread {activeDoc ? `· ${activeDoc.title}` : ""}
        </Text>
        <TextInput
          accessibilityLabel="New comment thread text"
          value={draft}
          onChangeText={setDraft}
          multiline
          placeholder="Add an anchored review note or @mention an agent…"
          placeholderTextColor={palette.textMuted}
          style={[
            styles.input,
            {
              minHeight: 72,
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
          accessibilityLabel="Post new comment thread"
          accessibilityState={{ disabled: !draft.trim() || !activeDoc }}
          onPress={() => void postComment()}
          disabled={!draft.trim() || !activeDoc}
          style={[
            styles.postBtn,
            {
              minHeight: 48,
              justifyContent: "center",
              backgroundColor: draft.trim() && activeDoc ? palette.accent : palette.disabled,
            },
          ]}
        >
          <Text
            style={[
              styles.postBtnText,
              { color: draft.trim() && activeDoc ? palette.accentText : palette.text, fontSize: scaled(14) },
            ]}
          >
            Post Thread
          </Text>
        </Pressable>
      </View>

      <View
        style={styles.filterRow}
        accessibilityRole="tablist"
        accessibilityLabel="Filter comment threads by status"
      >
        {FILTERS.map((f) => {
          const active = filter === f;
          return (
            <Pressable
              key={f}
              accessibilityRole="tab"
              accessibilityState={{ selected: active }}
              accessibilityLabel={`Show ${f} comment threads`}
              onPress={() => setFilter(f)}
              style={[
                styles.filterChip,
                {
                  minHeight: 44,
                  justifyContent: "center",
                  backgroundColor: active ? palette.accent : palette.surface,
                  borderColor: active ? palette.accent : palette.border,
                  borderWidth,
                },
              ]}
            >
              <Text
                style={[
                  styles.filterText,
                  { color: active ? palette.accentText : palette.text, fontSize: scaled(13.5) },
                ]}
              >
                {active ? "✓ " : ""}
                {f[0].toUpperCase() + f.slice(1)}
              </Text>
            </Pressable>
          );
        })}
      </View>

      {visible.length === 0 ? (
        <View
          style={[
            styles.emptyCard,
            { backgroundColor: palette.surface, borderColor: palette.border },
          ]}
        >
          <Text style={[styles.emptyCopy, { color: palette.textMuted }]}>
            No {filter === "all" ? "" : `${filter} `}comment threads yet. Comments live in the ADF
            append-only log without invalidating active revisions.
          </Text>
        </View>
      ) : (
        visible.map((thread) => (
          <ThreadCard
            key={`${thread.id.counter}:${thread.id.actor}`}
            thread={thread}
            onReply={handleReply}
            onToggleResolved={handleToggle}
          />
        ))
      )}
    </ScrollView>
  );
}

const styles = StyleSheet.create({
  screen: { flex: 1 },
  content: { padding: SPACING.lg, paddingBottom: SPACING.xxl },
  composer: {
    borderWidth: 1,
    borderRadius: RADII.md,
    padding: SPACING.md,
    marginBottom: SPACING.md,
    gap: SPACING.sm,
  },
  composerTitle: { fontSize: 14.5, fontWeight: "700" },
  input: {
    borderWidth: 1,
    borderRadius: RADII.sm,
    padding: SPACING.sm,
    minHeight: 68,
    fontSize: 14,
    textAlignVertical: "top",
  },
  postBtn: {
    borderRadius: RADII.sm,
    paddingVertical: 10,
    alignItems: "center",
  },
  postBtnText: { fontSize: 13.5, fontWeight: "700" },
  filterRow: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: SPACING.sm,
    marginBottom: SPACING.md,
  },
  filterChip: {
    borderWidth: 1,
    borderRadius: RADII.pill,
    paddingHorizontal: 12,
    paddingVertical: 6,
  },
  filterText: { fontSize: 12.5, fontWeight: "600" },
  emptyCard: {
    borderWidth: 1,
    borderRadius: RADII.md,
    padding: SPACING.lg,
  },
  emptyCopy: { fontSize: 13.5, lineHeight: 19 },
});
