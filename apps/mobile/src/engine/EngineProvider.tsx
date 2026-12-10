// SPDX-License-Identifier: AGPL-3.0-or-later
import React, {
  createContext,
  useCallback,
  useContext,
  useMemo,
  useRef,
  useState,
} from "react";
import { StyleSheet, View } from "react-native";
import { WebView } from "react-native-webview";
import { buildWasmBridgeHtml } from "./bridgeHtml";
import { MobileRecoveryStore } from "./recoveryStore";
import {
  CommentThread,
  EngineClient,
  ProposalView,
  TemplateSpec,
  TransportKind,
} from "./transport";
import { WasmWebViewTransport } from "./wasmBridge";

export interface ActiveDocumentMeta {
  id: string;
  title: string;
  kind: "document" | "spreadsheet" | "presentation" | "notebook";
  format: string;
  pages: number;
  dirty: boolean;
}

interface EngineContextValue {
  client: EngineClient;
  ready: boolean;
  transportKind: TransportKind;
  templates: TemplateSpec[];
  activeDoc: ActiveDocumentMeta | null;
  proposals: ProposalView[];
  comments: CommentThread[];
  pendingProposalCount: number;
  openCommentCount: number;
  recoveryStore: MobileRecoveryStore;
  companionUrl: string;
  setCompanionUrl: (url: string) => void;
  refreshState: () => Promise<void>;
  setActiveDoc: (doc: ActiveDocumentMeta | null) => void;
}

const EngineContext = createContext<EngineContextValue | null>(null);

export function EngineProvider({ children }: { children: React.ReactNode }) {
  const webViewRef = useRef<WebView | null>(null);
  const transportRef = useRef<WasmWebViewTransport>(new WasmWebViewTransport());
  const clientRef = useRef<EngineClient>(new EngineClient(transportRef.current));
  const recoveryRef = useRef<MobileRecoveryStore>(new MobileRecoveryStore());

  const [ready, setReady] = useState(false);
  const [templates, setTemplates] = useState<TemplateSpec[]>([]);
  const [activeDoc, setActiveDoc] = useState<ActiveDocumentMeta | null>(null);
  const [proposals, setProposals] = useState<ProposalView[]>([]);
  const [comments, setComments] = useState<CommentThread[]>([]);
  const [companionUrl, setCompanionUrl] = useState("ws://192.168.1.10:4180/adf-sync");

  const bridgeHtml = useMemo(() => buildWasmBridgeHtml("./irondoc_reader.js"), []);

  const refreshState = useCallback(async () => {
    const client = clientRef.current;
    try {
      const [nextProposals, nextComments, dirty, pages] = await Promise.all([
        client.listProposals(),
        client.listComments("all"),
        client.isDirty().catch(() => false),
        client.pageCount().catch(() => 0),
      ]);
      setProposals(nextProposals);
      setComments(nextComments);
      setActiveDoc((prev) => (prev ? { ...prev, dirty, pages } : prev));
    } catch {
      // No active document yet.
    }
  }, []);

  const onWebViewMessage = useCallback(
    (event: { nativeEvent: { data: string } }) => {
      const raw = event.nativeEvent.data;
      transportRef.current.handleMessage(raw);
      try {
        const parsed = JSON.parse(raw) as { type?: string };
        if (parsed.type === "ready") {
          setReady(true);
          void clientRef.current
            .listTemplates()
            .then(setTemplates)
            .catch(() => {});
        }
      } catch {
        // Ignore non-JSON messages.
      }
    },
    [],
  );

  const pendingProposalCount = useMemo(
    () => proposals.filter((p) => p.state === "pending").length,
    [proposals],
  );
  const openCommentCount = useMemo(
    () => comments.filter((c) => c.status === "open").length,
    [comments],
  );

  const value = useMemo<EngineContextValue>(
    () => ({
      client: clientRef.current,
      ready,
      transportKind: transportRef.current.kind,
      templates,
      activeDoc,
      proposals,
      comments,
      pendingProposalCount,
      openCommentCount,
      recoveryStore: recoveryRef.current,
      companionUrl,
      setCompanionUrl,
      refreshState,
      setActiveDoc,
    }),
    [
      ready,
      templates,
      activeDoc,
      proposals,
      comments,
      pendingProposalCount,
      openCommentCount,
      companionUrl,
      refreshState,
    ],
  );

  return (
    <EngineContext.Provider value={value}>
      {children}
      <View style={styles.hiddenHost} pointerEvents="none">
        <WebView
          ref={(node) => {
            webViewRef.current = node;
            if (node) {
              transportRef.current.attachSender((script) => node.injectJavaScript(script));
            } else {
              transportRef.current.detachSender();
            }
          }}
          originWhitelist={["about:blank", "file://*"]}
          source={{ html: bridgeHtml }}
          onMessage={onWebViewMessage}
          javaScriptEnabled
          allowFileAccess
          allowUniversalAccessFromFileURLs
        />
      </View>
    </EngineContext.Provider>
  );
}

export function useEngine(): EngineContextValue {
  const ctx = useContext(EngineContext);
  if (!ctx) throw new Error("useEngine must be used inside EngineProvider");
  return ctx;
}

const styles = StyleSheet.create({
  hiddenHost: {
    width: 1,
    height: 1,
    position: "absolute",
    opacity: 0,
    left: -100,
    top: -100,
  },
});
