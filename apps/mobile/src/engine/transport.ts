// SPDX-License-Identifier: AGPL-3.0-or-later
// Typed EngineTransport contract shared across:
//   - Tier 1: Expo Go local WASM WebView (`WasmWebViewTransport`)
//   - Tier 1B: LAN Desktop Companion (`CompanionBridgeTransport`)
//   - Tier 2: EAS Native Rust TurboModule (`RustNativeTurboTransport`)

export type TransportKind = "wasm-webview" | "companion" | "native";

export interface OpId {
  counter: number;
  actor: number;
}

export interface TemplateParam {
  name: string;
  label: string;
  kind: "text" | "number" | "date" | "enum";
  required: boolean;
  default_value?: string | null;
  options?: string[];
  description?: string;
}

export interface TemplateSpec {
  id: string;
  title: string;
  kind: "document" | "spreadsheet" | "presentation" | "notebook";
  summary: string;
  agent_guidance: string;
  params: TemplateParam[];
}

export interface ProposalView {
  id: OpId;
  proposer: number;
  proposer_name: string;
  proposer_is_agent: boolean;
  state: "pending" | "stale" | "accepted" | "rejected" | "withdrawn";
  rationale: string;
  reason?: string | null;
  commands: Array<Record<string, unknown>>;
}

export interface CellRangeRect {
  first_row: number;
  first_column: number;
  last_row: number;
  last_column: number;
}

export type CommentAnchor =
  | { anchor_kind: "block"; node: OpId; char_range?: [number, number] | null }
  | { anchor_kind: "cell_range"; sheet: number; range: CellRangeRect }
  | { anchor_kind: "pdf_region"; page: number; bounds: [number, number, number, number] }
  | { anchor_kind: "document" };

export interface CitationRef {
  doc_id: string;
  node: OpId;
  quote_hash: number;
}

export interface CommentMessage {
  id: OpId;
  author: number;
  author_name: string;
  is_agent: boolean;
  timestamp: number;
  body: string;
  mentions: string[];
  citations: CitationRef[];
  linked_proposal?: OpId | null;
  untrusted_data: boolean;
}

export interface CommentThread {
  id: OpId;
  anchor: CommentAnchor;
  status: "open" | "resolved" | "orphaned";
  messages: CommentMessage[];
}

export interface ExportLoss {
  code: string;
  severity: "info" | "warning" | "blocking";
  message: string;
  location?: string | null;
  count?: number | null;
}

export interface ExportPreview {
  format: string;
  deliverable: boolean;
  losses: ExportLoss[];
  warnings: string[];
  revision?: unknown;
}

export interface BlockSummary {
  index: number;
  id: OpId | null;
  text: string;
  author: string;
  by_agent: boolean;
}

export interface CellRegionWindow {
  revision: unknown;
  sheet: number;
  sheet_name?: string;
  sheets?: Array<{ index: number; name: string; hidden?: boolean }>;
  cells: Array<{
    row: number;
    column: number;
    address: string;
    display: string;
    formula?: string | null;
  }>;
}

export interface RebaseCheck {
  proposal: OpId;
  original_base: unknown;
  current_revision: unknown;
  disjoint: boolean;
  conflicting_transactions: OpId[];
  preview?: Record<string, unknown> | null;
  refusal?: string | null;
}

export interface PolicyDecision {
  allowed: boolean;
  actor_id: number;
  role: string;
  action: string;
  reason: string;
}

export interface SyncFrontier {
  schema: number;
  doc_id: string;
  vector_clock: Record<string, number>;
  op_count: number;
}

export interface CanvasOp {
  op: string;
  x?: number;
  y?: number;
  w?: number;
  h?: number;
  color?: string;
  width?: number;
  text?: string;
  size?: number;
  [key: string]: unknown;
}

export interface EngineTransport {
  readonly kind: TransportKind;
  isReady(): boolean;
  execute(action: string, params?: Record<string, unknown>, asUser?: boolean): Promise<Record<string, unknown>>;
  openBytes(bytes: Uint8Array, name?: string): Promise<Record<string, unknown>>;
  renderPage(width: number, height: number, zoom: number): Promise<CanvasOp[]>;
  pageCount(): Promise<number>;
  isDirty(): Promise<boolean>;
  capabilities(): Promise<Record<string, unknown>>;
}

export class EngineClient {
  constructor(private readonly transport: EngineTransport) {}

  get transportKind(): TransportKind {
    return this.transport.kind;
  }

  capabilities() {
    return this.transport.capabilities();
  }

  async listTemplates(): Promise<TemplateSpec[]> {
    const res = await this.transport.execute("list_templates", {}, false);
    if (typeof res.error === "string") throw new Error(res.error);
    return (res.templates as TemplateSpec[]) ?? [];
  }

  async createFromTemplate(templateId: string, params: Record<string, string | number> = {}) {
    const res = await this.transport.execute(
      "create_from_template",
      { template_id: templateId, params },
      true,
    );
    if (typeof res.error === "string") throw new Error(res.error);
    return res;
  }

  async createBlank(kind: "document" | "spreadsheet" | "presentation" | "notebook") {
    const res = await this.transport.execute("create", { kind }, true);
    if (typeof res.error === "string") throw new Error(res.error);
    return res;
  }

  openBytes(bytes: Uint8Array, name?: string) {
    return this.transport.openBytes(bytes, name);
  }

  getBlocks() {
    return this.transport.execute("get_blocks", {}, false);
  }

  getCellRegion(sheet = 0, row = 0, column = 0, rows = 20, columns = 8) {
    return this.transport.execute("get_cell_region", { sheet, row, column, rows, columns }, false);
  }

  async listProposals(): Promise<ProposalView[]> {
    const res = await this.transport.execute("list_proposals", {}, false);
    if (typeof res.error === "string") return [];
    return (res.proposals as ProposalView[]) ?? [];
  }

  previewProposal(proposal: OpId) {
    return this.transport.execute("preview_proposal", { proposal }, false);
  }

  async repreviewStaleProposal(proposal: OpId): Promise<RebaseCheck> {
    const res = await this.transport.execute("repreview_stale_proposal", { proposal }, false);
    if (typeof res.error === "string") throw new Error(res.error);
    return res.rebase as RebaseCheck;
  }

  async evaluatePolicy(
    action: string,
    role = "drafting_agent",
    actorId?: number,
  ): Promise<PolicyDecision> {
    const params: Record<string, unknown> = { action, role };
    if (typeof actorId === "number") params.actor_id = actorId;
    const res = await this.transport.execute("evaluate_policy", params, false);
    if (typeof res.error === "string") throw new Error(res.error);
    return res.decision as PolicyDecision;
  }

  proposeTransaction(
    baseRevision: unknown,
    commands: Array<Record<string, unknown>>,
    rationale: string,
  ) {
    return this.transport.execute(
      "propose_transaction",
      { base_revision: baseRevision, commands, rationale },
      false,
    );
  }

  acceptProposal(proposal: OpId, selectedCommands?: number[], rebasedRevision?: unknown) {
    const params: Record<string, unknown> = { proposal };
    if (selectedCommands && selectedCommands.length > 0) {
      params.selected_commands = selectedCommands;
    }
    if (rebasedRevision !== undefined) {
      params.rebased_revision = rebasedRevision;
    }
    return this.transport.execute("accept_proposal", params, true);
  }

  rejectProposal(proposal: OpId, reason: string) {
    return this.transport.execute("reject_proposal", { proposal, reason }, true);
  }

  async listComments(status?: "all" | "open" | "resolved" | "orphaned"): Promise<CommentThread[]> {
    const params = status && status !== "all" ? { status } : {};
    const res = await this.transport.execute("list_comments", params, false);
    if (typeof res.error === "string") return [];
    return (res.comments as CommentThread[]) ?? [];
  }

  addComment(anchor: CommentAnchor, body: string, asUser = true) {
    return this.transport.execute("add_comment", { anchor, body }, asUser);
  }

  replyComment(thread: OpId, body: string, asUser = true) {
    return this.transport.execute("reply_comment", { thread, body }, asUser);
  }

  resolveComment(thread: OpId) {
    return this.transport.execute("resolve_comment", { thread }, true);
  }

  reopenComment(thread: OpId) {
    return this.transport.execute("reopen_comment", { thread }, true);
  }

  async previewExport(to: string, sheet?: number): Promise<ExportPreview> {
    const params: Record<string, unknown> = { to };
    if (typeof sheet === "number") params.sheet = sheet;
    const res = await this.transport.execute("preview_export", params, false);
    if (typeof res.error === "string") throw new Error(res.error);
    return res as unknown as ExportPreview;
  }

  exportDocument(to: string, sheet?: number) {
    const params: Record<string, unknown> = { to };
    if (typeof sheet === "number") params.sheet = sheet;
    return this.transport.execute("export", params, true);
  }

  prepareSave() {
    return this.transport.execute("prepare_save", {}, true);
  }

  acknowledgeSave(token: string) {
    return this.transport.execute("acknowledge_save", { token }, true);
  }

  recoverySnapshot() {
    return this.transport.execute("recovery_snapshot", {}, false);
  }

  restoreRecovery(payload: Record<string, unknown>) {
    return this.transport.execute("restore_recovery", payload, true);
  }

  renderPage(width: number, height: number, zoom: number) {
    return this.transport.renderPage(width, height, zoom);
  }

  pageCount() {
    return this.transport.pageCount();
  }

  isDirty() {
    return this.transport.isDirty();
  }

  gotoPage(page: number) {
    return this.transport.execute("goto_page", { page }, true);
  }
}
