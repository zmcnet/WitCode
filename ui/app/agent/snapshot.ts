/**
 * Pure construction of ZCode v4 wire payloads from WitCode projection state:
 * hello handshake, conversation snapshots, sessions-index snapshots and topic
 * wire frames.
 */
import {
  V4_WIRE_PROTOCOL_VERSION,
  sessionsIndexTopic,
  type ConversationSnapshot,
  type ConversationTopicWireCandidate,
  type HelloMessage,
  type SessionPhase,
  type SessionSummary as V4SessionSummary,
  type SessionsIndexSnapshot,
  type SessionsIndexTopicWireCandidate,
  type TopicFrameDeliveryKind,
} from "@zcode/shared/zcode-protocol-v4";
import {
  buildPendingInteractions,
  type PendingApprovalRecord,
} from "./approval.js";
import {
  buildStreamingTailRows,
  mapProjectionToRows,
  type ProjectionState,
} from "./rows.js";
import type { StreamingTail } from "./streamTail.js";
import {
  collapseWhitespace,
  isRecord,
  parseTimestamp,
  randomUuid,
  readNonEmptyString,
  readNonNegativeInt,
  readString,
  truncateText,
} from "./util.js";

export const V4_LOG_EPOCH = "witcode-1";
export const DEFAULT_SESSION_TITLE = "新会话";
export const SESSION_TITLE_MAX_CHARS = 60;
/** Mirrors `REASONING_LEVEL_DISABLED` in `ui/app/services/mapping.ts` without a cross-layer import. */
export const REASONING_LEVEL_DISABLED = "disabled";

/** Normalizes an absent/blank reasoning level to WitCode's default `"disabled"` level. */
export function normalizeThought(value: string | undefined | null): string {
  const trimmed = value?.trim() ?? "";
  return trimmed.length > 0 ? trimmed : REASONING_LEVEL_DISABLED;
}

/** Builds the host-side hello consumed by `helloMessageSchema`. */
export function buildHelloMessage(
  now: number = Date.now(),
  connectionId: string = `witcode-${randomUuid()}`,
): HelloMessage {
  return {
    kind: "hello",
    protocolVersion: V4_WIRE_PROTOCOL_VERSION,
    connectionId,
    clientMode: "desktop-continuous",
    deliveryProfile: "continuous",
    serverTime: now,
    capabilities: {
      nativeDialogs: false,
      localTerminal: false,
      binaryFrames: false,
      compression: "none",
      independentPlanState: true,
    },
    auth: {},
  };
}

/** Correlates the clientHello to the connection id we published in hello. */
export function acknowledgeClientHello(): void {
  // WitCode's host boundary is in-process; there is no remote runtime to arm.
  // Accepting the clientHello is intentionally a no-op after schema validation
  // happens on the UI transport side.
}

export function deriveSessionMeta(
  state: ProjectionState,
  titleOverride?: string | null,
): { title: string; titleSource: "default" | "custom" } {
  const custom = titleOverride?.trim() ?? "";
  if (custom.length > 0) {
    return { title: custom, titleSource: "custom" };
  }
  const firstUserText = state.messages.find(
    (message) => message.role === "user" && message.content.trim().length > 0,
  )?.content;
  if (!firstUserText) {
    return { title: DEFAULT_SESSION_TITLE, titleSource: "default" };
  }
  const normalized = collapseWhitespace(firstUserText);
  return {
    title: truncateText(normalized, SESSION_TITLE_MAX_CHARS) || DEFAULT_SESSION_TITLE,
    titleSource: "default",
  };
}

function allowed(): { allowed: true } {
  return { allowed: true };
}

function denied(reasonCode: string): { allowed: false; reasonCode: string } {
  return { allowed: false, reasonCode };
}

export interface BuildConversationSnapshotParams {
  sessionId: string;
  state: ProjectionState;
  seq: number;
  revision: number;
  now?: number;
  timestampBase?: number;
  tail?: StreamingTail | null;
  pendingApprovals?: readonly PendingApprovalRecord[];
  titleOverride?: string | null;
  followupMode?: "queue" | "guide";
  collaborationMode?: string;
  provider?: string;
  model?: string;
  thought?: string;
  userCommandIds?: ReadonlyMap<string, string>;
}

export function buildConversationSnapshot(
  params: BuildConversationSnapshotParams,
): ConversationSnapshot {
  const now = params.now ?? Date.now();
  const timestampBase = params.timestampBase ?? now;
  const state = params.state;
  const pendingApprovals = params.pendingApprovals ?? [];

  const projectionRows = mapProjectionToRows(state, {
    timestampBase,
    userCommandIds: params.userCommandIds,
    pendingApprovals,
  });
  const tailRows = buildStreamingTailRows(params.tail ?? null, now);
  const windowRows: ConversationSnapshot["rows"]["window"] = [
    ...projectionRows,
    ...tailRows,
  ];

  const phase: SessionPhase =
    state.status === "running"
      ? "running"
      : state.status === "closed"
        ? "completedSuccess"
        : state.messages.length === 0
          ? "draft"
          : "completedSuccess";

  const pendingInteractions = buildPendingInteractions(pendingApprovals);
  const meta = deriveSessionMeta(state, params.titleOverride);
  const followupMode: "queue" | "guide" =
    params.followupMode === "guide" ? "guide" : "queue";
  const collaborationMode = params.collaborationMode?.trim() || "build";
  const provider = params.provider?.trim() ?? "";
  const model = params.model?.trim() ?? "";
  const thought = normalizeThought(params.thought);
  const modelSelection =
    provider.length > 0 && model.length > 0
      ? { providerId: provider, modelId: model, options: { reasoningLevel: thought } }
      : null;

  return {
    protocolVersion: 1,
    sessionId: params.sessionId,
    logEpoch: V4_LOG_EPOCH,
    seq: params.seq,
    revision: params.revision,
    control: {
      phase,
      sessionEnded: state.status === "closed",
      canStop: state.status === "running",
      stopState: "idle",
      stopTargetKind: "unknown",
      activeWorks: [],
      lastError: null,
      apiRetry: null,
    },
    availability: {
      fork: denied("guard.unsupported"),
      compact: denied("guard.unsupported"),
      switchModelConfig: denied("guard.unsupported"),
      setFollowupMode: allowed(),
      queueEdit: denied("guard.emptyQueue"),
      sendQueuedNow: denied("guard.emptyQueue"),
      pauseGoal: denied("guard.noGoal"),
      resumeGoal: denied("guard.noGoal"),
      rewindFiles: denied("guard.unsupported"),
    },
    inputRouting: { mode: "startNow" },
    meta,
    config: {
      ...(modelSelection ? { modelSelection } : {}),
      provider,
      model,
      thought,
      thoughtLevels: [],
      followupMode,
      mode: collaborationMode,
      planEnabled: false,
    },
    modelTransition: null,
    usage: {
      contextWindow: null,
      cumulative: {
        inputTokens: 0,
        outputTokens: 0,
        cacheReadTokens: 0,
        cacheWriteTokens: 0,
      },
    },
    queue: { items: [], autoDrain: true },
    pendingInteractions,
    pendingCommands: [],
    backgroundWorks: [],
    subagents: {
      revision: 0,
      childSessionIds: [],
      running: [],
      endedTotal: 0,
    },
    goal: null,
    plan: null,
    workspaceHookAdmission: null,
    rows: {
      window: windowRows,
      totalCount: windowRows.length,
      firstRowId: windowRows[0]?.rowId ?? null,
    },
  };
}

export interface ConversationWireFrameParams {
  sessionId: string;
  subscriptionId: string;
  deliveryKind: TopicFrameDeliveryKind;
  ordinal: number;
  snapshot: ConversationSnapshot;
  sentAt: number;
  logicalFrameId?: string;
}

export function buildConversationWireFrame(
  params: ConversationWireFrameParams,
): ConversationTopicWireCandidate {
  const topic = `conversation/${params.sessionId}`;
  return {
    wireVersion: V4_WIRE_PROTOCOL_VERSION,
    kind: "complete",
    deliveryKind: params.deliveryKind,
    logicalFrameId: params.logicalFrameId ?? randomUuid(),
    logicalFrameOrdinal: params.ordinal,
    topic,
    subscriptionId: params.subscriptionId,
    frame: {
      topic,
      subscriptionId: params.subscriptionId,
      fromSeq: 0,
      toSeq: params.snapshot.seq,
      sentAt: params.sentAt,
      payload: { kind: "snapshot", snapshot: params.snapshot },
    },
  };
}

// ── sessions-index ──

export interface RustSessionSummary {
  id: string;
  title: string;
  workspace: string;
  createdAt: string;
  updatedAt: string;
  status: string;
  lastSeq: number;
  running: boolean;
}

/** Normalizes `session_list` results; returns null when the payload is not an array. */
export function normalizeSessionList(raw: unknown): RustSessionSummary[] | null {
  if (!Array.isArray(raw)) return null;
  const sessions: RustSessionSummary[] = [];
  for (const entry of raw) {
    if (!isRecord(entry)) continue;
    const id = readNonEmptyString(entry.id) ?? readNonEmptyString(entry.sessionId);
    if (!id) continue;
    sessions.push({
      id,
      title: readString(entry.title) ?? DEFAULT_SESSION_TITLE,
      workspace: readString(entry.workspace) ?? "",
      createdAt: readString(entry.createdAt) ?? readString(entry.created_at) ?? "",
      updatedAt: readString(entry.updatedAt) ?? readString(entry.updated_at) ?? "",
      status: readString(entry.status) ?? "active",
      lastSeq: readNonNegativeInt(entry.lastSeq ?? entry.last_seq, 0),
      running: entry.running === true,
    });
  }
  return sessions;
}

export function normalizeWorkspacePathKey(path: string): string {
  const normalized = path.trim().replace(/\\/gu, "/").replace(/\/+$/u, "");
  return /^[A-Za-z]:\//u.test(normalized) ? normalized.toLowerCase() : normalized;
}

export function isSameWorkspacePath(left: string, right: string): boolean {
  const a = normalizeWorkspacePathKey(left);
  const b = normalizeWorkspacePathKey(right);
  if (!a || !b) return false;
  return a === b;
}

export interface SessionIndexOverride {
  titleOverride?: string | null;
  pendingApprovals?: readonly PendingApprovalRecord[];
}

export interface BuildSessionsIndexSnapshotParams {
  workspaceId: string;
  workspacePath: string;
  entries: readonly RustSessionSummary[];
  overrides?:
    | ReadonlyMap<string, SessionIndexOverride>
    | ((sessionId: string) => SessionIndexOverride | undefined);
  now: number;
}

export function buildSessionsIndexSnapshot(
  params: BuildSessionsIndexSnapshotParams,
): SessionsIndexSnapshot {
  const overrides = params.overrides;
  const lookupOverride =
    typeof overrides === "function"
      ? overrides
      : (sessionId: string) => overrides?.get(sessionId);
  const filterWorkspace = params.workspacePath.trim().length > 0;
  const sessions: V4SessionSummary[] = [];
  const seen = new Set<string>();

  for (const entry of params.entries) {
    if (seen.has(entry.id)) continue;
    if (filterWorkspace && entry.workspace.trim().length > 0) {
      if (!isSameWorkspacePath(entry.workspace, params.workspacePath)) continue;
    }
    seen.add(entry.id);

    const override = lookupOverride(entry.id);
    const customTitle = override?.titleOverride?.trim() ?? "";
    const approvals = override?.pendingApprovals ?? [];
    const lastActivityAt = parseTimestamp(entry.updatedAt, params.now);
    const createdAt = parseTimestamp(entry.createdAt, lastActivityAt);
    const phase: SessionPhase = entry.running ? "running" : "completedSuccess";
    const firstApproval = approvals[0];

    sessions.push({
      sessionId: entry.id,
      workspaceId: params.workspaceId,
      title: customTitle || entry.title.trim() || DEFAULT_SESSION_TITLE,
      titleSource: customTitle ? "custom" : "default",
      phase,
      sessionEnded: entry.status === "closed",
      hasBackgroundWork: false,
      lastActivityAt,
      createdAt,
      ...(firstApproval
        ? {
            pendingInteraction: {
              interactionId: firstApproval.interactionId,
              kind: "permission" as const,
              toolName: firstApproval.toolName,
            },
            pendingInteractionSummary: {
              permissionCount: approvals.length,
              userInputCount: 0,
            },
          }
        : {}),
    });
  }

  return {
    protocolVersion: 1,
    workspaceId: params.workspaceId,
    logEpoch: V4_LOG_EPOCH,
    sessions,
  };
}

export interface SessionsIndexWireFrameParams {
  workspaceId: string;
  subscriptionId: string;
  deliveryKind: TopicFrameDeliveryKind;
  ordinal: number;
  batchSeq: number;
  snapshot: SessionsIndexSnapshot;
  sentAt: number;
  logicalFrameId?: string;
}

export function buildSessionsIndexWireFrame(
  params: SessionsIndexWireFrameParams,
): SessionsIndexTopicWireCandidate {
  const topic = sessionsIndexTopic(params.workspaceId);
  return {
    wireVersion: V4_WIRE_PROTOCOL_VERSION,
    kind: "complete",
    deliveryKind: params.deliveryKind,
    logicalFrameId: params.logicalFrameId ?? randomUuid(),
    logicalFrameOrdinal: params.ordinal,
    topic,
    subscriptionId: params.subscriptionId,
    frame: {
      topic,
      subscriptionId: params.subscriptionId,
      fromSeq: 0,
      toSeq: params.batchSeq,
      sentAt: params.sentAt,
      payload: { kind: "snapshot", snapshot: params.snapshot },
    },
  };
}

// ── settings/model helpers ──

export interface ProviderDefaults {
  provider: string;
  model: string;
  thought: string;
}

/** Derives the effective provider/model from Rust `settings_get`. */
export function parseProviderDefaults(raw: unknown): ProviderDefaults {
  const empty: ProviderDefaults = {
    provider: "",
    model: "",
    thought: REASONING_LEVEL_DISABLED,
  };
  if (!isRecord(raw)) return empty;
  const providers = Array.isArray(raw.providers)
    ? raw.providers.filter((item): item is Record<string, unknown> => isRecord(item))
    : [];
  const active = readString(raw.active_provider) ?? readString(raw.activeProvider);
  const chosen =
    (active ? providers.find((provider) => readString(provider.id) === active) : undefined) ??
    providers[0];
  if (!chosen) return empty;
  return {
    provider: readString(chosen.id)?.trim() ?? "",
    model: readString(chosen.model)?.trim() ?? "",
    thought: normalizeThought(readString(chosen.thought)),
  };
}

export interface SessionModelSelection {
  provider: string;
  model: string;
  thought: string;
}

/** Reads `config.modelSelection` / `firstInput.modelSelection` from commands. */
export function readModelSelection(value: unknown): SessionModelSelection | null {
  if (!isRecord(value)) return null;
  const provider = readNonEmptyString(value.providerId);
  const model = readNonEmptyString(value.modelId);
  if (!provider || !model) return null;
  const options = isRecord(value.options) ? value.options : {};
  return {
    provider,
    model,
    thought: normalizeThought(readString(options.reasoningLevel)),
  };
}
