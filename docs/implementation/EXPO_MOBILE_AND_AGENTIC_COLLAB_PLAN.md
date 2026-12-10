# Expo Go Cross-Platform Mobile App & Agentic-First Collaboration Plan

**Status:** Architectural Blueprint & Implementation Roadmap  
**Applies to:** IronDocuments Engine (`irondocuments-rs`), Reader (`apps/reader`), Mobile (`apps/mobile`), Sync Relay (`services/adf-sync` optional)  
**Design Principles:** Local-first ADF truth · Zero silent drift across surfaces · Provenance-backed citations · Rationale-first human governance · Sleek, calm cross-platform UX

---

## 1. Executive Summary

IronDocuments already delivers one unified Rust engine (`irondocuments-rs`) serving CLI, MCP, WebAssembly Web Reader, and Desktop Reader through a single deterministic action vocabulary (`actions::ACTIONS`), append-only CRDT `OpLog`, schema-3 clock-free revision tokens, staged agent proposal queue (`src/proposal.rs`), live spreadsheet engine (`src/calc.rs`), and parameterized agentic templates (`src/templates.rs`).

This plan specifies two cohesive next-horizon pillars built directly on top of that foundation:

1. **Cross-Platform Mobile App via Expo Go (`apps/mobile/`):** A sleek iOS and Android client that runs **immediately in Expo Go without ejecting** (Tier 1) by hosting the existing `wasm-pack` Reader engine inside a hardened, offline-first `EngineBridge`, and upgrades seamlessly to native Rust FFI / JSI TurboModules in EAS Dev Client / App Store builds (Tier 2) with zero UI or state rewrites.
2. **Agentic-First Collaboration Tools:** Native anchored comment threads on stable `NodeId`s / cell ranges / PDF overlays, a rationale-first multi-agent proposal inbox with selective hunk acceptance, live ephemeral presence with one-tap agent `CancelToken` controls, and versioned `adf-sync/v1` frontier delta synchronization for deterministic offline-first convergence across desktop, web, mobile, and autonomous agents.

---

## 2. Part I — Cross-Platform Mobile App Using Expo Go

### 2.1 Why a Two-Tier Engine Transport Architecture?

Expo Go ships a fixed set of native modules and does not execute arbitrary Rust `cdylib` binaries directly. Rather than duplicating document parsing, formula evaluation, or ADF serialization in JavaScript (which would violate IronDocuments' single-engine invariant and create cross-surface divergence), `apps/mobile` abstracts engine execution behind a tiny typed `EngineTransport` interface:

```ts
export interface EngineTransport {
  readonly mode: "wasm-webview" | "native-turbo" | "companion-bridge";
  init(): Promise<void>;
  capabilities(): Promise<Capabilities>;
  execute(action: string, params?: Record<string, unknown>, asUser?: boolean): Promise<ActionResult>;
  renderPage(widthCss: number, heightCss: number, zoom: number, dpr: number): Promise<RenderOp[]>;
  isDirty(): Promise<boolean>;
  dispose(): Promise<void>;
}
```

| Tier | Runtime Target | Transport Implementation | Strengths | When Used |
|---|---|---|---|---|
| **Tier 1 (Zero-Eject)** | **Expo Go** (iOS & Android) | `WasmWebViewTransport` (embedded local `irondoc_reader_bg.wasm` bundle loaded via `expo-asset` / `expo-file-system` inside a hidden sandboxed `react-native-webview` worker) | Instant QR-code scan in Expo Go; 100% real Rust engine (`calc`, `templates`, `proposal`, `preview_export`, `verify`); 100% offline-capable; zero cloud dependency | Local development, rapid UX iteration, team demos, Expo Go testing |
| **Tier 1B (Optional LAN)** | **Expo Go + Desktop Host** | `CompanionBridgeTransport` (mTLS / short-lived pairing token WebSocket to local desktop `irondoc` / MCP host) | Instant access to large desktop workspaces, Typst/LaTeX compiler preview (`preview_source`), and live multi-agent desktop sessions | Mobile review companion for desktop agent runs |
| **Tier 2 (Production)** | **EAS Dev Client / Store Builds** | `RustNativeTurboTransport` (Expo Module wrapping `apps/reader/src/mobile.rs` via UniFFI / JSI TurboModule) | Zero WebView overhead, native memory speed on 100k+ row spreadsheets & large PDFs, background sync workers | App Store / Play Store production releases |

> **Architectural Guarantee:** Every UI screen, hook, reducer, theme token, and gesture handler talks strictly to `EngineTransport` using the exact `apps/reader/src/actions.rs` contract (`open_bytes`, `list_templates`, `create_from_template`, `get_blocks`, `get_cell_region`, `list_proposals`, `preview_proposal`, `accept_proposal`, `reject_proposal`, `preview_export`, `export`, `prepare_save`, `acknowledge_save`, `recovery_snapshot`, `restore_recovery`).

### 2.2 Expo Go Tech Stack & Dependencies

All Tier 1 dependencies are 100% Expo Go SDK-compatible:

- **Framework:** Expo SDK 52+ (managed workflow), React Native 0.76+, TypeScript strict mode
- **Navigation:** `expo-router` v4 (file-based typed routing, deep links `irondoc://doc/<doc_id>/proposal/<counter>:<actor>`)
- **UI & Motion:** `react-native-reanimated`, `react-native-gesture-handler`, `react-native-safe-area-context`, `expo-haptics`, `expo-blur` (glassmorphic sheets/headers)
- **Local Files & Persistence:** `expo-document-picker`, `expo-file-system`, `expo-sharing`, `expo-sqlite` (crash-safe recovery checkpoints + offline sync op queue mirroring `apps/reader/web/recovery.js`), `expo-asset`
- **Engine Bridge:** `react-native-webview` (hosting the local WASM runtime bundle with `originWhitelist={['about:blank', 'file://*']}`, zero remote network access)
- **Theming:** Shared generated TypeScript token file (`src/theme/palettes.ts`) synced by CI against `apps/reader/src/theme.rs` (`Palette::light()`, `Palette::dark()`, and all 16 Rodeo palettes) — preserving 100% WCAG AA 4.5:1 contrast parity across Desktop, Web, and Mobile!

### 2.3 Directory Blueprint (`apps/mobile/`)

```text
apps/mobile/
├── app.json                       # Expo Go config, scheme: "irondoc", adaptive icons
├── package.json
├── tsconfig.json
├── assets/
│   └── wasm/                      # Built by wasm-pack (irondoc_reader.js + .wasm + bridge.html)
├── src/
│   ├── engine/
│   │   ├── transport.ts           # EngineTransport interface + typed action wrappers
│   │   ├── wasmBridge.ts          # Tier 1 Expo Go WebView WASM RPC worker + request correlation
│   │   ├── nativeBridge.ts        # Tier 2 EAS TurboModule stub (swap-in ready)
│   │   └── recoveryStore.ts       # SQLite schema-1 recovery checkpoints + SHA-256 verification
│   ├── theme/
│   │   ├── palettes.ts            # Synced with apps/reader/src/theme.rs (Office Light/Dark + Rodeo)
│   │   └── ThemeProvider.tsx      # System colorScheme + manual override
│   ├── components/
│   │   ├── PageViewport.tsx       # Pinch-to-zoom, pan, swipe page turn, crisp DPR rendering
│   │   ├── TemplateCard.tsx       # Kind badge, summary, parameter chips
│   │   ├── ProposalDiffCard.tsx   # Rationale quote, Before/After diff hunks, swipe/tap actions
│   │   ├── ExportLossList.tsx     # Structured blocking / warning / info badges from preview_export
│   │   ├── SheetGrid.tsx          # Virtualized mobile grid + sticky headers + fx formula bar
│   │   └── PresencePill.tsx       # Active collaborators + live agent working/cancel bar
│   └── sync/
│       ├── client.ts              # adf-sync/v1 WebSocket client + offline retry queue
│       └── presence.ts            # Ephemeral cursor / agent-status channel
└── app/                           # Expo Router screens
    ├── _layout.tsx                # Root Theme + EngineProvider + GestureHandlerRootView
    ├── (tabs)/
    │   ├── index.tsx              # Home: Recent ADF files + Agentic Template Gallery
    │   ├── inbox.tsx              # Agentic Review Queue across open/synced docs
    │   ├── collab.tsx             # Live Spaces, Anchored Threads & Connected Agents
    │   └── settings.tsx           # Themes (18 palettes), Companion Pairing, Recovery Vault
    ├── doc/[id].tsx               # Full Document / Slide / Notebook / Sheet Studio Screen
    ├── template/[id].tsx          # Parameterized Template Configuration Modal Sheet
    └── export/[id].tsx            # Export Copy Modal with Live preview_export Loss Cards
```

### 2.4 Mobile-First UX & Interaction Design

1. **Home & Agentic Template Gallery (`(tabs)/index.tsx`):**
   - Clean, airy start surface with pull-to-refresh recent ADF files (showing save state dot, format pill, and pending proposal badge) and a horizontally scrollable category chip bar (`All`, `Documents`, `Spreadsheets`, `Presentations`, `Notebooks`) above crisp template cards driven by `list_templates`.
   - Tapping any template slides up a native bottom sheet (`template/[id].tsx`) with typed inputs (numeric keypad for `ParamKind::Number`, native date picker for `ParamKind::Date`, segmented pill control for `ParamKind::Enum`), plus the template's `agent_guidance` card.
2. **Document & Presentation Reader (`doc/[id].tsx`):**
   - Edge-to-edge document canvas on `--canvas` backdrop with 60 fps pinch-zoom (`Reanimated`), double-tap smart zoom, horizontal swipe page-turn, and auto-hiding translucent header/footer pill bars (`expo-blur`).
   - Long-press on a PDF page opens a radial quick-action menu (`Highlight`, `Margin Note`, `Cite Node`, `Ask Agent`) emitting `set_pdf_annotation` proposals or verified `doc_id` citations.
   - Slide decks expose a swipeable bottom thumbnail filmstrip + collapsible Speaker Notes drawer.
3. **Mobile Spreadsheet Workspace (`SheetGrid.tsx`):**
   - Virtualized 2D viewport over `get_cell_region` (never materializing 1M rows in JS memory!), frozen column/row headers, active row/col tint, floating bottom `fx` formula bar with quick formula tokens (`=`, `SUM(`, `IF(`, `:`, `$`), and an import-notes amber badge when `workbook.import_notes` is non-empty.
4. **Haptic Agent Review Inbox (`(tabs)/inbox.tsx`):**
   - Designed for 10-second mobile human-in-the-loop reviews:
     - Shows Proposer identity (`Claude (agent)` / `Codex (agent)`), rationale banner, citation verification checkmarks, and compact color-coded Before/After hunks.
     - Tactile **Accept** (success haptic) and **Reject with reason** (warning haptic + quick-reason chips like *"Needs citation"*, *"Out of scope"*, *"Rebase required"*).
     - **Stale badge** clearly disables Accept when the document moved on (matching IronDocuments' no-silent-rebase invariant!).
5. **Pre-Flight Export Sheet (`export/[id].tsx`):**
   - Calls `preview_export` before generating bytes, renders color-coded Blocking / Warning / Info cards (`ExportLossList`), and shares via native iOS Share Sheet / Android Intent (`expo-sharing`).

### 2.5 Mobile Delivery Milestones (M0–M4)

- **M0 — Expo Go Skeleton & WASM Bridge Spike (1 week):** Scaffold `apps/mobile`, bundle `wasm-pack` output, pass end-to-end `capabilities()` + `list_templates()` + `create_from_template()` + `get_blocks()` smoke test live on physical iOS & Android devices in Expo Go.
- **M1 — Sleek Reader, Template Gallery & Local Persistence (2 weeks):** Implement Home Gallery, Document/Slide/PDF Canvas viewport, SQLite crash-safe `RecoveryStore`, `expo-document-picker` open, native ADF save/share, and 18-theme palette sync test against `theme.rs`.
- **M2 — Touch Editors & Pre-Flight Export (2 weeks):** Implement Block Editor with Markdown preview/diff, Mobile `SheetGrid` + `fx` bar, PDF overlay highlights/notes, and `preview_export` loss-preview export flow.
- **M3 — Mobile Agentic Review Inbox & Companion Sync (2 weeks):** Implement `(tabs)/inbox.tsx`, live `adf-sync/v1` WebSocket delta sync, LAN Companion Pairing QR flow, and push/in-app alerts for agent proposals.
- **M4 — Tier 2 EAS Native Rust TurboModule & Store Readiness (2 weeks):** Wire `RustNativeTurboTransport` via UniFFI over `apps/reader/src/mobile.rs`, benchmark 100k-row workbooks & 500-page PDFs on device, add Maestro / Detox automated mobile GUI verification.

---

## 3. Part II — Agentic-First Collaboration Tools

Traditional office collaboration treats AI as a chat sidebar bolted onto a single-user editor or lets agents overwrite prose directly without audit trails. IronDocuments takes an **agentic-first** approach rooted in its CRDT `OpLog`, provenance hashes, and human-governed proposal queue:

> **Core Collaboration Invariant:** Humans and autonomous agents share one document model, one stable addressing scheme (`doc_id` + `NodeId` / cell coordinate), and one deterministic history. Ephemeral coordination (cursors, agent progress, cancellation) never pollutes durable ADF state; durable edits always carry cryptographic actor attribution and rationale.

### 3.1 Pillar 1 — Anchored Comment & Discussion Threads (ADF 1.20)

Comments are stored as append-only operations in the ADF `OpLog` (`Change::AddComment`, `Change::ReplyComment`, `Change::ResolveThread`, `Change::ReopenThread`) so they survive offline work, compaction, and cross-surface sync without ever mutating the body text.

#### Stable Anchor Model
```rust
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "anchor_kind", rename_all = "snake_case")]
pub enum CommentAnchor {
    /// Prose paragraph/heading/list/table/code block, slide block, or notebook page block.
    Block {
        node: NodeId,
        /// Optional UTF-8 character span inside the block's rendered text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_range: Option<(u32, u32)>,
    },
    /// Spreadsheet single cell or rectangular range (follows structural row/col edits!).
    CellRange {
        sheet_id: u32,
        range: crate::sheet::Range,
    },
    /// Page-anchored PDF rectangle (fractional lower-left coordinates, matching pdf_overlay).
    PdfRegion {
        page: u32,
        bounds: [f32; 4],
    },
    /// Document-level review thread.
    Document,
}
```

#### Agentic Thread Capabilities
- **Stable across edits:** `Block` anchors track `NodeId` across insertions/moves; `CellRange` anchors rewrite automatically alongside formulas during `structural_edit` row/column inserts & deletes; if an anchor node is deleted, the thread transitions to `Orphaned` (preserving historical context rather than silently vanishing!).
- **Verifiable Citations in Comments:** Any comment or agent reply may attach `citations: Vec<CitationRef>` (`{ doc_id, node, quote_hash }`) verified live by `NodeVerifier` so reviewers see a green **Verified** or amber **Drifted** badge right inside the thread!
- **Scoped `@agent` Dispatch:** A human comment mentioning `@agent` (e.g., `"@analyst verify Q3 payroll formula against Assumptions"`) emits a typed `TaskDirective` referencing that exact anchor and revision token — turning a discussion comment directly into a scoped, auditable agent proposal linked back to the thread (`linked_proposal: Option<OpId>`).
- **Prompt-Injection Firewall:** Every comment from external/untrusted actors is flagged in retrieval output as `untrusted_comment_data` and NEVER elevated into system authority or auto-executed commands.

### 3.2 Pillar 2 — Rationale-First Proposal Inbox & Selective Hunk Acceptance

IronDocuments already has `src/proposal.rs` (`propose_transaction`, `list_proposals`, `preview_proposal`, `accept_proposal`, `reject_proposal`, `withdraw_proposal`) and transaction `rationale` (shipped in PR #34). Collaboration v2 elevates this into a full **GitHub-PR-grade Review Inbox** inside Desktop, Web, and Expo Go:

1. **Enriched Proposal Envelope:**
   - `rationale`: structured human-readable summary ("Why this change was proposed")
   - `evidence`: list of `(doc_id, node, snippet)` provenance citations checked automatically on preview
   - `thread_id`: optional link to the anchored discussion thread that requested the work
   - `agent_meta`: `{ model_id?, tool_surface, run_id }` recorded for auditability
2. **Selective Hunk Acceptance (`accept_proposal_subset`):**
   - When an agent proposes a 6-command transaction (e.g., updating 4 paragraphs and 2 table cells), a human reviewer can toggle individual commands/hunks **Approve / Skip** in the diff view.
   - Accepting a subset atomically commits ONLY the approved commands as one human-attributed transaction (`AcceptReceipt` records both `proposal_id` and `accepted_indices`), marks the original proposal `PartiallyAccepted`, and records an explicit rejection reason for skipped hunks so the agent knows what was declined and why!
3. **Explicit Human-Assisted Rebase (Never Silent):**
   - IronDocuments strictly refuses stale proposals when the document revision moved on.
   - For collaboration ergonomics without sacrificing safety, the UI adds a **"Re-preview against current revision"** button (`repreview_stale_proposal`) that validates whether the commands touch disjoint targets from intervening edits, shows a fresh full Before/After diff against the *current* revision, and requires an explicit second human click to accept — preserving 100% of the "nothing applied without reviewing against the current state" guarantee.

### 3.3 Pillar 3 — Ephemeral Presence & Live Agent Activity Controls

Ephemeral state is strictly isolated from the durable ADF `OpLog` (never written to `.adf` files):

```json
{
  "type": "presence_frame",
  "doc_id": "a4f19c...",
  "actor_id": 7,
  "actor_name": "Claude Analyst",
  "is_agent": true,
  "status": "working",
  "task": "Reconciling Q2 budget variance formulas",
  "focus": { "anchor_kind": "cell_range", "sheet_id": 0, "range": "B5:F10" },
  "cancel_token_id": "run-9821f",
  "ttl_ms": 15000
}
```

- **Human Presence:** Colored selection rings on active blocks/cells with actor initials pill (WCAG AA contrast badges).
- **Agent Working Bar + One-Tap Cancel:** Whenever an autonomous agent is analyzing, drafting, or running a long recalculation, all connected clients (Desktop, Web, Expo Go) show a calm non-blocking status pill (`"Agent working on Summary!B5:F10…"` + **`Cancel`** button). Clicking **`Cancel`** signals the engine's existing `CancelToken` (shipped in PR #34), cleanly halting the operation with zero partial writes!

### 3.4 Pillar 4 — `adf-sync/v1` Frontier Delta Sync & Offline Convergence

Because ADF already models edits as an append-only `OpLog` with globally unique `OpId { counter, actor }` and stable `doc_id` lineage, multi-device and multi-actor sync requires NO separate database document format:

1. **Actor ID Allocation:** Each client device or registered agent holds a unique 64-bit `actor` ID issued per workspace (avoiding hardcoded `ACTOR_USER=1` / `ACTOR_AGENT=2` collisions across devices while preserving backward compatibility for local single-user files).
2. **Frontier Handshake (`adf-sync/v1` over WebSocket / HTTPS):**
   - Client connects with `{ doc_id, base_snapshot_hash, vector_clock: { actor -> max_counter } }`.
   - Peer/Relay responds with strictly missing `Op` records + missing `Actor` metadata entries.
   - Client validates every incoming `Op` through the same canonical decoder & invariants, merges into its in-memory `OpLog`, and invalidates only affected sections / `CalcGraph` cells!
3. **Deterministic Convergence & Explicit Conflict Surfacing:**
   - Disjoint block edits, disjoint cell edits, comments, and proposals commute and merge cleanly with zero user interruption.
   - Concurrent edits to the *same* block or *same* cell converge deterministically via Lamport clock `(counter, actor)` tie-breaking, AND emit a non-blocking **Concurrent Edit Notice** (linking to `history_conflicts`) so a human can inspect the overridden text and one-click restore or merge if desired!
4. **Local-First & Zero Vendor Lock-In:**
   - Works identically over:
     - **Peer-to-Peer / LAN Sync** (Desktop <-> Expo Go mobile on local Wi-Fi)
     - **Self-Hosted Open-Source Relay (`services/adf-sync`)** (stateless encrypted blob + op-delta relay; optional end-to-end envelope encryption using per-workspace symmetric keys so the relay cannot read document plaintext!)
     - **Git / Shared Filesystem Merge (`irondoc merge base.adf ours.adf theirs.adf --output merged.adf`)** for asynchronous air-gapped workflows!

### 3.5 Pillar 5 — Multi-Agent Scoped Governance (NS-ONTO-001)

Every collaboration workspace defines an explicit, inspectable `WorkspacePolicy` declared in the ontology:

| Role / Capability Scope | Read & Verify | Comment & Mention | Create From Template | Propose Edits | Accept / Reject Proposals | Direct Commit |
|---|---|---|---|---|---|---|
| **Viewer (Human)** | Yes | Optional | No | No | No | No |
| **Reviewer (Human)** | Yes | Yes | Yes | Yes | Yes | Yes |
| **Research Agent** | Yes | Yes (cited) | Yes (new file) | No | No | No |
| **Drafting Agent (Scoped)** | Yes | Yes | Yes (new file) | Yes (restricted to assigned sections/ranges) | No | No |
| **Formatting / Formula Agent** | Yes | Yes | No | `set_style`, `recalculate`, `structural_edit` only | No | No |

- **Enforcement Point:** Checked identically inside `command::commit` / `proposal::propose` (never only in UI buttons!) so CLI, MCP, Web, Desktop, and Expo Go enforce the exact same security boundaries.
- **Audit Log:** Every policy decision, proposal acceptance, partial acceptance, and template instantiation is immutable inside the ADF `OpLog` and queryable via `irondoc history` / MCP `edit_state`.

---

## 4. Integrated Implementation Roadmap (Collaboration C0–C4 + Mobile M0–M4)

| Phase | Engine & Protocol (`irondocuments-rs`) | Desktop & Web UI (`apps/reader`) | Mobile (`apps/mobile` Expo Go) | Verification Gate |
|---|---|---|---|---|
| **Phase 0 (Foundation) [SHIPPED]** | `src/sync.rs` deterministic `merge_adf` + `adf-sync/v1` frontier/delta wire types + CLI `merge` + MCP `merge_documents` | — | **M0 [SHIPPED]:** `apps/mobile/` Expo Go scaffold + `WasmWebViewTransport` verified live against compiled Rust WASM | Deterministic convergence & conflict suite (`tests/phase0_sync_comments.rs`); `apps/mobile/scripts/verify-mobile.mjs` |
| **Phase 1 (Anchored Threads) [SHIPPED]** | ADF 1.21 (tag 24) `CommentAnchor` + `src/comments.rs` + compaction/merge survival + CLI/MCP/Reader actions + NS-ONTO-001 | Web Reader anchored comment threads (`web/comments.js`) + Desktop ribbon comment wiring | **M1 [SHIPPED]:** Home Gallery, Page/Grid Studio, Review Inbox, Threads, Settings, Export Loss modal, SQLite RecoveryStore, Office palette parity | Cross-surface CLI/MCP/Reader tests + Playwright `web/test-collab.mjs` |
| **Phase 2 (Proposal Inbox v2) [SHIPPED]** | `accept_proposal_subset`, `repreview_stale_proposal`, `accept_repreviewed` (`src/proposal.rs`) + MCP/Reader | Hunk-level checkboxes & explicit stale re-preview / rebase flow (`web/proposals.js`) | **M2 [SHIPPED]:** Mobile selective hunks, stale re-preview/rebase, export loss sheet | Selective hunk & explicit stale-rebase undo/redo (`tests/phase2_3_sync_relay_policy.rs`, `web/test-collab.mjs`) |
| **Phase 3 (Live Sync & Presence) [SHIPPED]** | Zero-dependency RFC 6455 WebSocket + HTTP `adf-sync/v1` relay (`src/relay.rs`, `irondoc serve`), ephemeral `PresenceFrame` hub & remote `CancelToken` signaling | Live Sync, Presence & Agent Cancel bar (`web/collab-sync.js`) | **M3 [SHIPPED]:** `PresencePill.tsx` with Agent Working Cancel bar + `CompanionBridgeTransport` | Multi-client WebSocket convergence & remote `CancelToken` integration test (`tests/phase2_3_sync_relay_policy.rs`) |
| **Phase 4 (Scoped Governance & Production Mobile) [GOVERNANCE SHIPPED]** | `WorkspacePolicy` role/section/sheet/command enforcement (`src/policy.rs`, CLI `policy`, MCP/Reader `evaluate_policy`, NS-ONTO-001) | Policy Role Inspector in Live Sync & Governance drawer | **M4 (Next):** EAS Tier 2 `RustNativeTurboTransport` prebuild & 100k-cell mobile device benchmark | Policy refusal security suite (`tests/phase2_3_sync_relay_policy.rs`) |

---

## 5. Immediate Next Implementation Slice

When work starts on this plan, begin with **Phase 0 + M0 in parallel**:
1. Add `irondoc merge` (deterministic `OpLog` union + conflict report) and `CommentAnchor` data structures in `irondocuments-rs/src/comments.rs`.
2. Scaffold `apps/mobile/` (Expo Go TypeScript template) consuming the existing `apps/reader/web/pkg/` WASM bundle via `WasmWebViewTransport`, proving the **Agentic Template Gallery + Live ADF Document Viewer + Proposal Review Queue** running natively on iOS and Android inside Expo Go within a single milestone.
