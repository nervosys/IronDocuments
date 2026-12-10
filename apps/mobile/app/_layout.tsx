// SPDX-License-Identifier: AGPL-3.0-or-later
import React from "react";
import { Stack } from "expo-router";
import { StatusBar } from "expo-status-bar";
import { GestureHandlerRootView } from "react-native-gesture-handler";
import { EngineProvider } from "@/engine/EngineProvider";
import { ThemeProvider, useTheme } from "@/theme/ThemeProvider";

function RootNavigator() {
  const { palette } = useTheme();
  return (
    <>
      <StatusBar style={palette.isDark ? "light" : "dark"} />
      <Stack
        screenOptions={{
          headerStyle: { backgroundColor: palette.surface },
          headerTintColor: palette.text,
          headerShadowVisible: false,
          contentStyle: { backgroundColor: palette.window },
        }}
      >
        <Stack.Screen name="(tabs)" options={{ headerShown: false }} />
        <Stack.Screen name="doc/[id]" options={{ title: "Document Studio" }} />
        <Stack.Screen
          name="template/[id]"
          options={{ title: "Configure Template", presentation: "modal" }}
        />
        <Stack.Screen
          name="export/[id]"
          options={{ title: "Export Preview", presentation: "modal" }}
        />
      </Stack>
    </>
  );
}

export default function RootLayout() {
  return (
    <GestureHandlerRootView style={{ flex: 1 }}>
      <ThemeProvider>
        <EngineProvider>
          <RootNavigator />
        </EngineProvider>
      </ThemeProvider>
    </GestureHandlerRootView>
  );
}
