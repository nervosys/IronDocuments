// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { Tabs } from "expo-router";
import { Ionicons } from "@expo/vector-icons";
import { useEngine } from "@/engine/EngineProvider";
import { useTheme } from "@/theme/ThemeProvider";

export default function TabsLayout() {
  const { palette } = useTheme();
  const { pendingProposalCount, openCommentCount } = useEngine();

  return (
    <Tabs
      screenOptions={{
        headerStyle: { backgroundColor: palette.surface },
        headerTintColor: palette.text,
        headerShadowVisible: false,
        tabBarStyle: {
          backgroundColor: palette.surface,
          borderTopColor: palette.border,
        },
        tabBarActiveTintColor: palette.accent,
        tabBarInactiveTintColor: palette.textMuted,
      }}
    >
      <Tabs.Screen
        name="index"
        options={{
          title: "Home",
          headerTitle: "IronDocuments",
          tabBarIcon: ({ color, size }) => <Ionicons name="documents-outline" size={size} color={color} />,
        }}
      />
      <Tabs.Screen
        name="inbox"
        options={{
          title: "Review",
          headerTitle: "Agentic Review Inbox",
          tabBarBadge: pendingProposalCount > 0 ? pendingProposalCount : undefined,
          tabBarIcon: ({ color, size }) => <Ionicons name="git-pull-request-outline" size={size} color={color} />,
        }}
      />
      <Tabs.Screen
        name="threads"
        options={{
          title: "Threads",
          headerTitle: "Anchored Comments",
          tabBarBadge: openCommentCount > 0 ? openCommentCount : undefined,
          tabBarIcon: ({ color, size }) => <Ionicons name="chatbubbles-outline" size={size} color={color} />,
        }}
      />
      <Tabs.Screen
        name="settings"
        options={{
          title: "Settings",
          headerTitle: "Studio & Sync",
          tabBarIcon: ({ color, size }) => <Ionicons name="options-outline" size={size} color={color} />,
        }}
      />
    </Tabs>
  );
}
