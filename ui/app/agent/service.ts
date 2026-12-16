/**
 * WitCode → ZCode v4 agent service adapter.
 *
 * Bridges the ZCode desktop UI's v4 conversation/sessions-index transport to
 * WitCode's existing Rust Tauri commands and events:
 *   - `projection_open` / `projection_snapshot` / `projection_subscribe` Channel
 *   - `submit_intent` (send_message / cancel_run)
 *   - `approval_answer`, `session_list`, `settings_get`
 *   - `witcode://stream-delta`, `witcode://stream-end`, `witcode://approval-requested`
 *
 * ACK-only v4 semantics: subscribe returns an ACK and the initial complete
 * snapshot frame is delivered asynchronously through the workspace frame event.
 */
import type { IServiceAccessor } from "@zcode/services";
import {
  clientHelloSchema,
  type CommandAck,
  type CommandsQueryResult,
  type ConversationTopicWireCandidate,
  type SessionsIndexTopicWireCandidate,
  type TopicFrameDeliveryKind,
  type V4ConversationPlansResult,
  type V4ConversationResyncResult,
  type V4ConversationRowsRangeResult,
  type V4ConversationSubscribeResult,
  type V4SessionsIndexSubscribeResult,
} from "@zcode/shared/zcode-protocol-v4";
import {
  buildPendingApprovalRecord,
  normalizeApprovalRequest,
  resolvePermissionAnswer,
  type PendingApprovalRecord,
} from "./approval.js";
import {
  createTauriAgentBridge,
  toReadableError,
  type AgentBridge,
  type AgentChannel,
  type AgentEventEnvelope,
} from "./bridge.js";
import {
  countNonUserMessages,
  normalizeProjectionSnapshot,
  type ProjectionState,
  type ProjectionStatus,
} from "./rows.js";
import {
  buildConversationSnapshot,
  buildConversationWireFrame,
  buildHelloMessage,
  buildSessionsIndexSnapshot,
  buildSessionsIndexWireFrame,
  isSameWorkspacePath,
  normalizeSessionList,
  normalizeThought,
  parseProviderDefaults,
  readModelSelection,
  V4_LOG_EPOCH,
  type ProviderDefaults,
  type RustSessionSummary,
  type SessionModelSelection,
} from "./snapshot.js";
import {
  applyStreamDelta,
  applyStreamEnd,
  normalizeStreamDelta,
  normalizeStreamEnd,
  type StreamingTail,
} from "./streamTail.js";
import {
  isRecord,
  isUuid,
  randomUuid,
  readNonEmptyString,
  readString,
} from "./util.js";

export interface CreateWitCodeAgentServiceOptions {
  workspacePath?: string;
  /** Test/dependency-injection hook; defaults to the Tauri v2 runtime bridge. */
  bridge?: AgentBridge;
}

export interface AgentWorkspaceTarget {
  workspacePath?: string;
  workspaceIdentity?: string;
}

interface WorkspaceTarget {
  workspacePath: string;
  workspaceIdentity?: string;
}

interface Disposable {
  dispose(): void;
}

type FrameListener<T> = (payload: T) => void;
type FrameEvent<T> = (listener: FrameListener<T>) => Disposable;

interface ConversationSubscriptionParams extends AgentWorkspaceTarget {
  sessionId?: string;
  base?: { logEpoch: string; seq: number };
  visibility?: "foreground" | "background";
  retryInitialization?: string;
}

interface ConversationResyncParams extends AgentWorkspaceTarget {
  subscriptionId?: string;
  base?: { logEpoch: string; seq: number } | null;
  forceSnapshot?: boolean;
  runtimePolicy?: "start-if-needed" | "existing-only";
}

interface ConversationUnsubscribeParams extends AgentWorkspaceTarget {
  subscriptionId?: string;
}

interface ConversationCommandParams extends AgentWorkspaceTarget {
  projectId?: string | null;
  envelope?: unknown;
}

interface CommandsQueryParams extends AgentWorkspaceTarget {
  commands?: unknown;
  clock?: boolean;
}

interface RowsRangeParams extends AgentWorkspaceTarget {
  sessionId?: string;
  beforeRowId?: number;
  limit?: number;
}

interface PlansParams extends AgentWorkspaceTarget {
  sessionId?: string;
}

interface SessionsIndexSubscribeParams extends AgentWorkspaceTarget {
  base?: { logEpoch: string; seq: number };
  visibility?: "foreground" | "background";
  subscriberScope?: string;
  runtimePolicy?: "start-if-needed" | "existing-only";
}

interface AcceptedUserCommand {
  commandId: string;
  text: string;
  minUserIndex: number;
  bound: boolean;
}

interface SessionRecord {
  sessionId: string;
  workspace: WorkspaceTarget;
  state: ProjectionState | null;
  stateSignature: string | null;
  gen: number | null;
  rustRev: number | null;
  revision: number;
  openedInRust: boolean;
  projectionSubscribed: boolean;
  channel: AgentChannel<unknown> | null;
  channelToken: number;
  projectionOpenPromise: Promise<void> | null;
  refreshTimer: ReturnType<typeof setTimeout> | null;
  tail: StreamingTail | null;
  pendingApprovals: Map<string, PendingApprovalRecord>;
  titleOverride: string | null;
  followupMode: "queue" | "guide" | undefined;
  collaborationMode: string | undefined;
  modelSelection: SessionModelSelection | null;
  acceptedUserCommands: AcceptedUserCommand[];
  userCommandIdByMessageId: Map<string, string>;
  activeSubscriptions: Set<ConversationSubscription>;
  createdAt: number;
  timestampBase: number;
}

interface ConversationSubscription {
  subscriptionId: string;
  sessionId: string;
  workspace: WorkspaceTarget;
  seq: number;
  nextOrdinal: number;
  emitTimer: ReturnType<typeof setTimeout> | null;
  disposed: boolean;
  initialEmitted: boolean;
  forcedDeliveryKind: TopicFrameDeliveryKind | null;
}

interface SessionsIndexSubscription {
  subscriptionId: string;
  workspaceId: string;
  workspace: WorkspaceTarget;
  seq: number;
  nextOrdinal: number;
  emitTimer: ReturnType<typeof setTimeout> | null;
  disposed: boolean;
  initialEmitted: boolean;
  forcedDeliveryKind: TopicFrameDeliveryKind | null;
}

interface ListenerEntry<T> {
  workspace: WorkspaceTarget;
  listener: FrameListener<T>;
}

const ONLINE_EMIT_THROTTLE_MS = 30;
const PROJECTION_REFRESH_THROTTLE_MS = 30;
const MAX_PENDING_FRAMES = 64;
const MAX_ACCEPTED_COMMANDS = 64;

export function createWitCodeAgentServiceImpl(
  options: CreateWitCodeAgentServiceOptions = {},
): IServiceAccessor["zcodeAgentService"] {
  const bridge = options.bridge ?? createTauriAgentBridge();
  const defaultWorkspacePath = options.workspacePath?.trim() ?? "";
  const connectionId = `witcode-${randomUuid()}`;

  const sessions = new Map<string, SessionRecord>();
  const conversationSubscriptions = new Map<string, ConversationSubscription>();
  const sessionsIndexSubscriptions = new Map<string, SessionsIndexSubscription>();
  const conversationFrameListeners = new Set<ListenerEntry<ConversationTopicWireCandidate>>();
  const sessionsIndexFrameListeners = new Set<ListenerEntry<SessionsIndexTopicWireCandidate>>();
  let pendingConversationFrames: Array<{
    workspace: WorkspaceTarget;
    frame: ConversationTopicWireCandidate;
  }> = [];
  let pendingSessionsIndexFrames: Array<{
    workspace: WorkspaceTarget;
    frame: SessionsIndexTopicWireCandidate;
  }> = [];

  let unlistenCallbacks: Array<() => void> = [];
  let eventListenersReady = false;
  let eventListenersPromise: Promise<void> | null = null;
  let disposed = false;

  let providerDefaults: ProviderDefaults | null = null;
  let providerDefaultsPromise: Promise<void> | null = null;
  let sessionListCache: RustSessionSummary[] | null = null;
  let sessionsIndexRefreshTimer: ReturnType<typeof setTimeout> | null = null;

  // ── small helpers ──

  function assertAlive(): void {
    if (disposed) {
      throw new Error("WitCode Agent 服务已释放，请重新创建服务实例");
    }
  }

  function normalizeWorkspace(
    target: AgentWorkspaceTarget | null | undefined,
    fallbackPath: string = defaultWorkspacePath,
  ): WorkspaceTarget {
    const path = readNonEmptyString(target?.workspacePath) ?? readNonEmptyString(fallbackPath) ?? "";
    const identity = readNonEmptyString(target?.workspaceIdentity);
    return identity ? { workspacePath: path, workspaceIdentity: identity } : { workspacePath: path };
  }

  function workspaceKey(workspace: WorkspaceTarget): string {
    return workspace.workspaceIdentity?.trim() || workspace.workspacePath.trim();
  }

  function requireWorkspace(
    target: AgentWorkspaceTarget | null | undefined,
    action: string,
  ): WorkspaceTarget {
    const workspace = normalizeWorkspace(target);
    if (!workspaceKey(workspace)) {
      throw new Error(`${action}失败：缺少工作区路径`);
    }
    return workspace;
  }

  function workspaceMatches(left: WorkspaceTarget, right: WorkspaceTarget): boolean {
    const leftIdentity = left.workspaceIdentity?.trim();
    const rightIdentity = right.workspaceIdentity?.trim();
    if (leftIdentity && rightIdentity) return leftIdentity === rightIdentity;
    if (!left.workspacePath.trim() || !right.workspacePath.trim()) {
      return workspaceKey(left) === workspaceKey(right);
    }
    return isSameWorkspacePath(left.workspacePath, right.workspacePath);
  }

  async function invokeBackend<T>(
    command: string,
    args: Record<string, unknown> | undefined,
    fallback: string,
  ): Promise<T> {
    try {
      return await bridge.invoke<T>(command, args);
    } catch (error) {
      throw toReadableError(error, fallback);
    }
  }

  function getOrCreateSession(sessionId: string, workspace: WorkspaceTarget): SessionRecord {
    const existing = sessions.get(sessionId);
    if (existing) {
      if (!existing.workspace.workspacePath && workspace.workspacePath) {
        existing.workspace = { ...existing.workspace, workspacePath: workspace.workspacePath };
      }
      if (!existing.workspace.workspaceIdentity && workspace.workspaceIdentity) {
        existing.workspace = {
          ...existing.workspace,
          workspaceIdentity: workspace.workspaceIdentity,
        };
      }
      return existing;
    }
    const now = Date.now();
    const record: SessionRecord = {
      sessionId,
      workspace: { ...workspace },
      state: null,
      stateSignature: null,
      gen: null,
      rustRev: null,
      revision: 0,
      openedInRust: false,
      projectionSubscribed: false,
      channel: null,
      channelToken: 0,
      projectionOpenPromise: null,
      refreshTimer: null,
      tail: null,
      pendingApprovals: new Map(),
      titleOverride: null,
      followupMode: undefined,
      collaborationMode: undefined,
      modelSelection: null,
      acceptedUserCommands: [],
      userCommandIdByMessageId: new Map(),
      activeSubscriptions: new Set(),
      createdAt: now,
      timestampBase: now,
    };
    sessions.set(sessionId, record);
    return record;
  }

  function countUserMessages(state: ProjectionState | null): number {
    if (!state) return 0;
    let count = 0;
    for (const message of state.messages) {
      if (message.role === "user") count += 1;
    }
    return count;
  }

  // ── event listeners (Tauri events) ──

  function extractEventPayload(envelope: unknown): unknown {
    if (isRecord(envelope) && "payload" in envelope) return envelope.payload;
    return envelope;
  }

  function ensureEventListeners(): Promise<void> {
    if (eventListenersReady) return Promise.resolve();
    if (eventListenersPromise) return eventListenersPromise;
    eventListenersPromise = (async () => {
      if (eventListenersReady) return;
      const registrations: Array<[string, (envelope: AgentEventEnvelope<unknown>) => void]> = [
        [
          "witcode://stream-delta",
          (envelope) => handleStreamDelta(extractEventPayload(envelope)),
        ],
        ["witcode://stream-end", (envelope) => handleStreamEnd(extractEventPayload(envelope))],
        [
          "witcode://approval-requested",
          (envelope) => handleApprovalRequested(extractEventPayload(envelope)),
        ],
      ];
      const results = await Promise.all(
        registrations.map(async ([eventName, handler]) => {
          try {
            const off = await bridge.listen(eventName, handler);
            if (typeof off !== "function") return true;
            // disposeAll 可能在 listen 异步返回前执行：立即退订，避免泄漏监听。
            if (disposed) {
              try {
                off();
              } catch {
                // ignore
              }
              return false;
            }
            unlistenCallbacks.push(off);
            return true;
          } catch {
            return false;
          }
        }),
      );
      if (!disposed) {
        eventListenersReady = results.every(Boolean);
      }
    })().finally(() => {
      eventListenersPromise = null;
    });
    return eventListenersPromise;
  }

  // ── provider defaults ──

  function ensureProviderDefaults(): Promise<void> {
    if (providerDefaults) return Promise.resolve();
    if (providerDefaultsPromise) return providerDefaultsPromise;
    providerDefaultsPromise = (async () => {
      try {
        const raw = await bridge.invoke<unknown>("settings_get");
        providerDefaults = parseProviderDefaults(raw);
      } catch {
        providerDefaults = { provider: "", model: "", thought: normalizeThought("") };
      }
    })().finally(() => {
      providerDefaultsPromise = null;
    });
    return providerDefaultsPromise;
  }

  // ── projection state + tail lifecycle ──

  function bindAcceptedUserCommands(session: SessionRecord): void {
    if (!session.state || session.acceptedUserCommands.length === 0) return;
    const userMessages = session.state.messages.filter((message) => message.role === "user");
    for (const command of session.acceptedUserCommands) {
      if (command.bound) continue;
      for (let index = Math.max(0, command.minUserIndex); index < userMessages.length; index += 1) {
        const message = userMessages[index];
        if (!message) continue;
        if (session.userCommandIdByMessageId.has(message.id)) continue;
        if (message.content !== command.text) continue;
        session.userCommandIdByMessageId.set(message.id, command.commandId);
        command.bound = true;
        break;
      }
    }
    session.acceptedUserCommands = session.acceptedUserCommands
      .filter((command) => !command.bound)
      .slice(-MAX_ACCEPTED_COMMANDS);
  }

  function enqueueAcceptedUserCommand(
    session: SessionRecord,
    commandId: string,
    text: string,
    minUserIndex: number,
  ): void {
    const previousMappings = session.userCommandIdByMessageId.size;
    session.acceptedUserCommands.push({
      commandId,
      text,
      minUserIndex,
      bound: false,
    });
    if (session.acceptedUserCommands.length > MAX_ACCEPTED_COMMANDS) {
      session.acceptedUserCommands = session.acceptedUserCommands.slice(-MAX_ACCEPTED_COMMANDS);
    }
    bindAcceptedUserCommands(session);
    if (session.userCommandIdByMessageId.size !== previousMappings) {
      session.revision += 1;
      emitToSessionSubscriptions(session, false);
    }
  }

  function applyProjectionState(
    session: SessionRecord,
    state: ProjectionState,
    gen?: number | null,
    rev?: number | null,
  ): boolean {
    const signature = JSON.stringify({
      status: state.status,
      lastSeq: state.lastSeq,
      messages: state.messages,
    });
    if (gen !== undefined && gen !== null) session.gen = gen;
    if (rev !== undefined && rev !== null) session.rustRev = rev;
    if (session.stateSignature === signature) {
      session.state = state;
      return false;
    }

    const previous = session.state;
    session.state = state;
    session.stateSignature = signature;
    bindAcceptedUserCommands(session);

    if (session.tail) {
      const grewPastBaseline =
        countNonUserMessages(state) > session.tail.baselineMessageCount;
      const leftRunning =
        previous?.status === "running" && state.status !== "running";
      if (grewPastBaseline || leftRunning || state.status === "closed") {
        session.tail = null;
      }
    }

    session.revision += 1;
    emitToSessionSubscriptions(session, false);
    if (previous && previous.status !== state.status) {
      signalSessionListChanged();
    }
    return true;
  }

  function handleProjectionMessage(session: SessionRecord, token: number, raw: unknown): void {
    if (token !== session.channelToken) return;
    if (!isRecord(raw)) return;
    const type = readString(raw.type);
    if (type === "snapshot") {
      const snapshot = normalizeProjectionSnapshot(raw);
      if (!snapshot) return;
      applyProjectionState(session, snapshot.state, snapshot.gen, snapshot.rev);
      return;
    }
    if (type === "delta" || type === "resync_required") {
      scheduleProjectionRefresh(session);
    }
  }

  function scheduleProjectionRefresh(session: SessionRecord): void {
    if (session.refreshTimer !== null) return;
    session.refreshTimer = setTimeout(() => {
      session.refreshTimer = null;
      void refreshSessionProjection(session);
    }, PROJECTION_REFRESH_THROTTLE_MS);
  }

  async function refreshSessionProjection(session: SessionRecord): Promise<boolean> {
    try {
      const raw = await bridge.invoke<unknown>("projection_snapshot", {
        sessionId: session.sessionId,
      });
      const snapshot = normalizeProjectionSnapshot(raw);
      if (!snapshot) return false;
      return applyProjectionState(session, snapshot.state, snapshot.gen, snapshot.rev);
    } catch {
      return false;
    }
  }

  async function openProjection(session: SessionRecord): Promise<void> {
    const args: Record<string, unknown> = { sessionId: session.sessionId };
    if (session.workspace.workspacePath.trim()) {
      args.workspacePath = session.workspace.workspacePath;
    }
    const raw = await invokeBackend<unknown>("projection_open", args, "打开会话失败");
    const snapshot = normalizeProjectionSnapshot(raw);
    if (!snapshot) {
      throw new Error("打开会话失败：WitCode 后端返回的投影数据格式无效");
    }
    session.openedInRust = true;
    applyProjectionState(session, snapshot.state, snapshot.gen, snapshot.rev);
  }

  async function ensureSessionOpened(session: SessionRecord): Promise<void> {
    await ensureEventListeners();
    await ensureProviderDefaults();
    if (session.openedInRust) return;
    await openProjection(session);
  }

  function ensureProjectionReady(session: SessionRecord): Promise<void> {
    if (session.projectionOpenPromise) return session.projectionOpenPromise;
    const promise = (async () => {
      await ensureSessionOpened(session);
      if (!session.projectionSubscribed) {
        const token = ++session.channelToken;
        const channel = bridge.createChannel<unknown>();
        channel.onmessage = (message) => {
          if (token !== session.channelToken) return;
          handleProjectionMessage(session, token, message);
        };
        session.channel = channel;
        try {
          await invokeBackend<unknown>(
            "projection_subscribe",
            { sessionId: session.sessionId, channel },
            "订阅会话投影失败",
          );
          if (token === session.channelToken) {
            session.projectionSubscribed = true;
          } else {
            try {
              channel.onmessage = null;
            } catch {
              // ignore
            }
          }
        } catch (error) {
          if (token === session.channelToken) {
            session.channel = null;
            channel.onmessage = null;
          }
          throw error;
        }
      }
    })().finally(() => {
      if (session.projectionOpenPromise === promise) {
        session.projectionOpenPromise = null;
      }
    });
    session.projectionOpenPromise = promise;
    return promise;
  }

  function closeSessionProjection(session: SessionRecord): void {
    if (session.refreshTimer !== null) {
      clearTimeout(session.refreshTimer);
      session.refreshTimer = null;
    }
    session.channelToken += 1;
    const channel = session.channel;
    session.channel = null;
    session.projectionSubscribed = false;
    session.tail = null;
    if (channel) {
      try {
        channel.onmessage = null;
      } catch {
        // ignore
      }
    }
  }

  // ── streaming + approval events ──

  function handleStreamDelta(raw: unknown): void {
    const delta = normalizeStreamDelta(raw);
    if (!delta) return;
    const session = sessions.get(delta.sessionId);
    if (!session || session.activeSubscriptions.size === 0) return;
    const baseline = countNonUserMessages(session.state);
    session.tail = applyStreamDelta(session.tail, delta, baseline);
    session.revision += 1;
    emitToSessionSubscriptions(session, false);
  }

  function handleStreamEnd(raw: unknown): void {
    const end = normalizeStreamEnd(raw);
    if (!end) return;
    const session = sessions.get(end.sessionId);
    if (!session || !session.tail) return;
    const next = applyStreamEnd(session.tail, end);
    if (next === session.tail) return;
    session.tail = next;
    session.revision += 1;
    emitToSessionSubscriptions(session, false);
  }

  function handleApprovalRequested(raw: unknown): void {
    const payload = normalizeApprovalRequest(raw);
    if (!payload) return;
    const session = getOrCreateSession(payload.sessionId, normalizeWorkspace(undefined));
    const record = buildPendingApprovalRecord(payload, Date.now());
    session.pendingApprovals.set(record.correlationId, record);
    session.revision += 1;
    emitToSessionSubscriptions(session, false);
    signalSessionListChanged();
  }

  // ── conversation frame subscription emission ──

  function scheduleConversationEmit(
    session: SessionRecord,
    subscription: ConversationSubscription,
    immediate: boolean,
  ): void {
    if (subscription.disposed) return;
    if (immediate) {
      if (subscription.emitTimer !== null) {
        clearTimeout(subscription.emitTimer);
        subscription.emitTimer = null;
      }
      subscription.emitTimer = setTimeout(() => {
        subscription.emitTimer = null;
        emitConversationSnapshot(session, subscription);
      }, 0);
      return;
    }
    if (subscription.emitTimer !== null) return;
    subscription.emitTimer = setTimeout(() => {
      subscription.emitTimer = null;
      emitConversationSnapshot(session, subscription);
    }, ONLINE_EMIT_THROTTLE_MS);
  }

  function emitConversationSnapshot(
    session: SessionRecord,
    subscription: ConversationSubscription,
  ): void {
    if (subscription.disposed || !session.state) return;
    const deliveryKind: TopicFrameDeliveryKind =
      subscription.forcedDeliveryKind ?? (subscription.initialEmitted ? "online" : "initial");
    subscription.forcedDeliveryKind = null;
    const seq = subscription.seq + 1;
    subscription.seq = seq;
    const ordinal = subscription.nextOrdinal;
    subscription.nextOrdinal += 1;
    const now = Date.now();
    const snapshot = buildConversationSnapshot({
      sessionId: session.sessionId,
      state: session.state,
      seq,
      revision: Math.max(1, session.revision),
      now,
      timestampBase: session.timestampBase,
      tail: session.tail,
      pendingApprovals: Array.from(session.pendingApprovals.values()),
      titleOverride: session.titleOverride,
      followupMode: session.followupMode,
      collaborationMode: session.collaborationMode,
      provider: session.modelSelection?.provider ?? providerDefaults?.provider ?? "",
      model: session.modelSelection?.model ?? providerDefaults?.model ?? "",
      thought: session.modelSelection?.thought ?? providerDefaults?.thought ?? "",
      userCommandIds: session.userCommandIdByMessageId,
    });
    const frame = buildConversationWireFrame({
      sessionId: session.sessionId,
      subscriptionId: subscription.subscriptionId,
      deliveryKind,
      ordinal,
      snapshot,
      sentAt: now,
    });
    subscription.initialEmitted = true;
    emitConversationFrame(subscription.workspace, frame);
  }

  function emitToSessionSubscriptions(session: SessionRecord, immediate: boolean): void {
    for (const subscription of Array.from(session.activeSubscriptions)) {
      scheduleConversationEmit(session, subscription, immediate);
    }
  }

  function emitConversationFrame(
    workspace: WorkspaceTarget,
    frame: ConversationTopicWireCandidate,
  ): void {
    let delivered = false;
    for (const entry of Array.from(conversationFrameListeners)) {
      if (!workspaceMatches(entry.workspace, workspace)) continue;
      delivered = true;
      try {
        entry.listener(frame);
      } catch {
        // One broken listener must not prevent delivery to the others.
      }
    }
    if (delivered) return;
    pendingConversationFrames.push({ workspace: { ...workspace }, frame });
    if (pendingConversationFrames.length > MAX_PENDING_FRAMES) {
      pendingConversationFrames = pendingConversationFrames.slice(-MAX_PENDING_FRAMES);
    }
  }

  function createConversationFrameEvent(target: AgentWorkspaceTarget): FrameEvent<ConversationTopicWireCandidate> {
    const workspace = normalizeWorkspace(target);
    return (listener) => {
      const entry: ListenerEntry<ConversationTopicWireCandidate> = { workspace, listener };
      conversationFrameListeners.add(entry);
      if (pendingConversationFrames.length > 0) {
        const matched = pendingConversationFrames.filter((pending) =>
          workspaceMatches(pending.workspace, workspace),
        );
        if (matched.length > 0) {
          pendingConversationFrames = pendingConversationFrames.filter(
            (pending) => !workspaceMatches(pending.workspace, workspace),
          );
          for (const pending of matched) {
            try {
              listener(pending.frame);
            } catch {
              // ignore listener errors during drain
            }
          }
        }
      }
      return {
        dispose() {
          conversationFrameListeners.delete(entry);
        },
      };
    };
  }

  // ── sessions-index emission ──

  function notifyWindowSessionsChanged(): void {
    try {
      const target = (globalThis as { window?: { dispatchEvent?: (event: unknown) => boolean } })
        .window;
      if (!target || typeof target.dispatchEvent !== "function") return;
      const CustomEventCtor = (globalThis as { CustomEvent?: new (type: string) => unknown })
        .CustomEvent;
      target.dispatchEvent(
        CustomEventCtor ? new CustomEventCtor("witcode:sessions-changed") : { type: "witcode:sessions-changed" },
      );
    } catch {
      // ignore environments without CustomEvent/window
    }
  }

  function signalSessionListChanged(): void {
    notifyWindowSessionsChanged();
    scheduleSessionsIndexRefresh();
  }

  async function fetchSessionListFresh(): Promise<RustSessionSummary[]> {
    const raw = await invokeBackend<unknown>("session_list", undefined, "读取会话列表失败");
    const parsed = normalizeSessionList(raw);
    if (!parsed) {
      throw new Error("读取会话列表失败：WitCode 后端返回格式无效");
    }
    sessionListCache = parsed;
    return parsed;
  }

  function scheduleSessionsIndexRefresh(): void {
    if (sessionsIndexSubscriptions.size === 0) return;
    if (sessionsIndexRefreshTimer !== null) return;
    sessionsIndexRefreshTimer = setTimeout(() => {
      sessionsIndexRefreshTimer = null;
      void (async () => {
        try {
          await fetchSessionListFresh();
        } catch {
          return;
        }
        for (const subscription of Array.from(sessionsIndexSubscriptions.values())) {
          scheduleSessionsIndexEmit(subscription, false);
        }
      })();
    }, ONLINE_EMIT_THROTTLE_MS);
  }

  function scheduleSessionsIndexEmit(
    subscription: SessionsIndexSubscription,
    immediate: boolean,
  ): void {
    if (subscription.disposed) return;
    if (immediate) {
      if (subscription.emitTimer !== null) {
        clearTimeout(subscription.emitTimer);
        subscription.emitTimer = null;
      }
      subscription.emitTimer = setTimeout(() => {
        subscription.emitTimer = null;
        emitSessionsIndexSnapshot(subscription);
      }, 0);
      return;
    }
    if (subscription.emitTimer !== null) return;
    subscription.emitTimer = setTimeout(() => {
      subscription.emitTimer = null;
      emitSessionsIndexSnapshot(subscription);
    }, ONLINE_EMIT_THROTTLE_MS);
  }

  function emitSessionsIndexSnapshot(subscription: SessionsIndexSubscription): void {
    if (subscription.disposed) return;
    if (!sessionListCache) return;
    const deliveryKind: TopicFrameDeliveryKind =
      subscription.forcedDeliveryKind ?? (subscription.initialEmitted ? "online" : "initial");
    subscription.forcedDeliveryKind = null;
    const seq = subscription.seq + 1;
    subscription.seq = seq;
    const ordinal = subscription.nextOrdinal;
    subscription.nextOrdinal += 1;
    const now = Date.now();
    const snapshot = buildSessionsIndexSnapshot({
      workspaceId: subscription.workspaceId,
      workspacePath: subscription.workspace.workspacePath,
      entries: sessionListCache,
      overrides: (sessionId) => {
        const session = sessions.get(sessionId);
        if (!session) return undefined;
        if (!session.titleOverride && session.pendingApprovals.size === 0) return undefined;
        return {
          titleOverride: session.titleOverride,
          pendingApprovals: Array.from(session.pendingApprovals.values()),
        };
      },
      now,
    });
    const frame = buildSessionsIndexWireFrame({
      workspaceId: subscription.workspaceId,
      subscriptionId: subscription.subscriptionId,
      deliveryKind,
      ordinal,
      batchSeq: seq,
      snapshot,
      sentAt: now,
    });
    subscription.initialEmitted = true;
    emitSessionsIndexFrame(subscription.workspace, frame);
  }

  function emitSessionsIndexFrame(
    workspace: WorkspaceTarget,
    frame: SessionsIndexTopicWireCandidate,
  ): void {
    let delivered = false;
    for (const entry of Array.from(sessionsIndexFrameListeners)) {
      if (!workspaceMatches(entry.workspace, workspace)) continue;
      delivered = true;
      try {
        entry.listener(frame);
      } catch {
        // ignore
      }
    }
    if (delivered) return;
    pendingSessionsIndexFrames.push({ workspace: { ...workspace }, frame });
    if (pendingSessionsIndexFrames.length > MAX_PENDING_FRAMES) {
      pendingSessionsIndexFrames = pendingSessionsIndexFrames.slice(-MAX_PENDING_FRAMES);
    }
  }

  function createSessionsIndexFrameEvent(
    target: AgentWorkspaceTarget,
  ): FrameEvent<SessionsIndexTopicWireCandidate> {
    const workspace = normalizeWorkspace(target);
    return (listener) => {
      const entry: ListenerEntry<SessionsIndexTopicWireCandidate> = { workspace, listener };
      sessionsIndexFrameListeners.add(entry);
      if (pendingSessionsIndexFrames.length > 0) {
        const matched = pendingSessionsIndexFrames.filter((pending) =>
          workspaceMatches(pending.workspace, workspace),
        );
        if (matched.length > 0) {
          pendingSessionsIndexFrames = pendingSessionsIndexFrames.filter(
            (pending) => !workspaceMatches(pending.workspace, workspace),
          );
          for (const pending of matched) {
            try {
              listener(pending.frame);
            } catch {
              // ignore
            }
          }
        }
      }
      return {
        dispose() {
          sessionsIndexFrameListeners.delete(entry);
        },
      };
    };
  }

  // ── command handling ──

  function makeAck(
    commandId: string,
    status: CommandAck["status"],
    revision: number,
    extra: {
      reasonCode?: string;
      message?: string;
      result?: CommandAck["result"];
    } = {},
  ): CommandAck {
    return {
      commandId,
      status,
      revisionAtDecision: Number.isFinite(revision) ? revision : 0,
      ...(extra.reasonCode !== undefined ? { reasonCode: extra.reasonCode } : {}),
      ...(extra.message !== undefined ? { message: extra.message } : {}),
      ...(extra.result !== undefined ? { result: extra.result } : {}),
    };
  }

  function rejectedAck(
    commandId: string,
    revision: number,
    reasonCode: string,
    message: string,
  ): CommandAck {
    return makeAck(commandId, "rejected", revision, { reasonCode, message });
  }

  function resolveNewSessionId(candidate: string | undefined): string {
    if (candidate) {
      const trimmed = candidate.trim();
      const withoutPrefix = trimmed.startsWith("sess_") ? trimmed.slice("sess_".length) : trimmed;
      if (isUuid(withoutPrefix)) return withoutPrefix;
      if (isUuid(trimmed)) return trimmed;
    }
    return randomUuid();
  }

  async function handleCreateSessionCommand(args: {
    commandId: string;
    payload: Record<string, unknown>;
    requestedSessionId: string | undefined;
    workspace: WorkspaceTarget;
  }): Promise<CommandAck> {
    const { commandId, payload, requestedSessionId, workspace } = args;
    const sessionId = resolveNewSessionId(requestedSessionId);
    const payloadWorkspaceId = readNonEmptyString(payload.workspaceId);
    const effectiveWorkspace: WorkspaceTarget =
      !workspaceKey(workspace) && payloadWorkspaceId
        ? normalizeWorkspace({ workspacePath: payloadWorkspaceId })
        : workspace;
    const session = getOrCreateSession(sessionId, effectiveWorkspace);

    const config = isRecord(payload.config) ? payload.config : {};
    const firstInput = isRecord(payload.firstInput) ? payload.firstInput : null;

    const followupMode = readString(config.followupMode);
    if (followupMode === "queue" || followupMode === "guide") {
      session.followupMode = followupMode;
    }
    const configMode = readString(config.mode)?.trim();
    if (configMode === "build" || configMode === "plan") {
      session.collaborationMode = configMode;
    }
    const firstInputMode = firstInput ? readString(firstInput.mode)?.trim() : undefined;
    if (!session.collaborationMode && (firstInputMode === "build" || firstInputMode === "plan")) {
      session.collaborationMode = firstInputMode;
    }
    const modelSelection =
      readModelSelection(config.modelSelection) ??
      (firstInput ? readModelSelection(firstInput.modelSelection) : null);
    if (modelSelection) {
      session.modelSelection = modelSelection;
    } else {
      const configProvider = readString(config.provider)?.trim() ?? "";
      const configModel = readString(config.model)?.trim() ?? "";
      if (configProvider && configModel) {
        session.modelSelection = {
          provider: configProvider,
          model: configModel,
          thought: normalizeThought(readString(config.thought)),
        };
      }
    }

    await ensureSessionOpened(session);

    const firstText = firstInput ? readString(firstInput.text) : undefined;
    let inputInfo: { delivery: "startNow"; inputId: string } | undefined;
    if (firstText !== undefined && firstText.trim().length > 0) {
      const baselineUserCount = countUserMessages(session.state);
      await invokeBackend<unknown>(
        "submit_intent",
        { sessionId: session.sessionId, intent: { type: "send_message", text: firstText } },
        "发送首条消息失败",
      );
      enqueueAcceptedUserCommand(session, commandId, firstText, baselineUserCount);
      await refreshSessionProjection(session);
      inputInfo = { delivery: "startNow", inputId: commandId };
    }

    signalSessionListChanged();
    return makeAck(commandId, "accepted", Math.max(1, session.revision), {
      result: {
        type: "createSession",
        sessionId: session.sessionId,
        ...(inputInfo ? { input: inputInfo } : {}),
      },
    });
  }

  async function handleSendTextCommand(
    session: SessionRecord,
    commandId: string,
    payload: Record<string, unknown>,
  ): Promise<CommandAck> {
    const text = readString(payload.text);
    if (text === undefined) {
      return rejectedAck(commandId, session.revision, "witcode.invalid_payload", "消息内容无效");
    }
    if (text.trim().length === 0) {
      // Throw so SessionPane surfaces the real reason in the composer error banner
      // (a rejected ACK only displays ack.reasonCode there).
      throw new Error("消息内容不能为空");
    }
    await ensureSessionOpened(session);
    const baselineUserCount = countUserMessages(session.state);
    await invokeBackend<unknown>(
      "submit_intent",
      { sessionId: session.sessionId, intent: { type: "send_message", text } },
      "发送消息失败",
    );
    enqueueAcceptedUserCommand(session, commandId, text, baselineUserCount);
    await refreshSessionProjection(session);
    signalSessionListChanged();
    return makeAck(commandId, "accepted", Math.max(1, session.revision), {
      result: { type: "inputAccepted", delivery: "startNow", inputId: commandId },
    });
  }

  async function handleStopCommand(
    session: SessionRecord,
    commandId: string,
  ): Promise<CommandAck> {
    await ensureSessionOpened(session);
    await invokeBackend<unknown>(
      "submit_intent",
      { sessionId: session.sessionId, intent: { type: "cancel_run" } },
      "停止任务失败",
    );
    const hadApprovals = session.pendingApprovals.size > 0;
    if (hadApprovals) session.pendingApprovals.clear();
    await refreshSessionProjection(session);
    if (hadApprovals) {
      session.revision += 1;
      emitToSessionSubscriptions(session, false);
    }
    signalSessionListChanged();
    return makeAck(commandId, "accepted", Math.max(1, session.revision));
  }

  async function handleResolveInteractionCommand(
    session: SessionRecord,
    commandId: string,
    clientId: string,
    payload: Record<string, unknown>,
  ): Promise<CommandAck> {
    const interactionId = readNonEmptyString(payload.interactionId);
    if (!interactionId) {
      return rejectedAck(commandId, session.revision, "witcode.invalid_payload", "缺少交互标识");
    }
    if (!isRecord(payload.answer)) {
      return rejectedAck(commandId, session.revision, "witcode.invalid_payload", "缺少审批应答");
    }
    const resolved = resolvePermissionAnswer(payload.answer);
    const pending = session.pendingApprovals.get(interactionId);
    const correlationId = pending?.correlationId ?? interactionId;
    const args: Record<string, unknown> = {
      correlationId,
      decision: resolved.decision,
    };
    if (resolved.reason !== undefined) args.reason = resolved.reason;
    if (resolved.scope !== undefined) args.scope = resolved.scope;
    await invokeBackend<unknown>("approval_answer", args, "提交审批结果失败");
    const removed = session.pendingApprovals.delete(interactionId);
    if (removed) {
      session.revision += 1;
      emitToSessionSubscriptions(session, false);
      signalSessionListChanged();
    }
    return makeAck(commandId, "accepted", Math.max(1, session.revision), {
      result: {
        type: "resolveInteraction",
        resolvedBy: { clientId, optionId: resolved.optionId },
      },
    });
  }

  function handleRenameSessionCommand(
    session: SessionRecord,
    commandId: string,
    payload: Record<string, unknown>,
  ): CommandAck {
    const title = readString(payload.title);
    if (title === undefined) {
      return rejectedAck(commandId, session.revision, "witcode.invalid_payload", "会话标题无效");
    }
    const trimmed = title.trim();
    if (!trimmed) {
      return rejectedAck(commandId, session.revision, "witcode.invalid_payload", "会话标题不能为空");
    }
    session.titleOverride = trimmed;
    session.revision += 1;
    emitToSessionSubscriptions(session, false);
    signalSessionListChanged();
    return makeAck(commandId, "accepted", Math.max(1, session.revision));
  }

  function handleSetFollowupModeCommand(
    session: SessionRecord,
    commandId: string,
    payload: Record<string, unknown>,
  ): CommandAck {
    const mode = readString(payload.mode);
    if (mode !== "queue" && mode !== "guide") {
      return rejectedAck(commandId, session.revision, "witcode.invalid_payload", "跟随模式无效");
    }
    const changed = (session.followupMode ?? "queue") !== mode;
    session.followupMode = mode;
    if (changed) {
      session.revision += 1;
      emitToSessionSubscriptions(session, false);
    }
    return makeAck(commandId, "accepted", Math.max(1, session.revision));
  }

  function handleSwitchCollaborationModeCommand(
    session: SessionRecord,
    commandId: string,
    payload: Record<string, unknown>,
  ): CommandAck {
    const mode = readString(payload.mode)?.trim() ?? "";
    if (mode === "build" || mode === "plan") {
      const changed = (session.collaborationMode ?? "build") !== mode;
      session.collaborationMode = mode;
      if (changed) {
        session.revision += 1;
        emitToSessionSubscriptions(session, false);
      }
      return makeAck(commandId, "accepted", Math.max(1, session.revision));
    }
    if (mode === "edit" || mode === "yolo" || mode === "guarded") {
      return rejectedAck(
        commandId,
        session.revision,
        "witcode.unsupported",
        "WitCode 当前仅支持 build 与 plan 协作模式，无法切换到可能绕过审批的模式",
      );
    }
    return rejectedAck(commandId, session.revision, "witcode.invalid_payload", "协作模式无效");
  }

  async function sendConversationCommandV4(
    params: ConversationCommandParams,
  ): Promise<CommandAck> {
    assertAlive();
    const envelope = params?.envelope;
    if (!isRecord(envelope)) {
      return rejectedAck("", 0, "witcode.invalid_payload", "命令格式无效");
    }
    const commandId = readString(envelope.commandId)?.trim() ?? "";
    const type = readString(envelope.type)?.trim() ?? "";
    const clientId = readString(envelope.clientId) ?? "";
    const payload = isRecord(envelope.payload) ? envelope.payload : {};
    if (!commandId || !type) {
      return rejectedAck(commandId, 0, "witcode.invalid_payload", "命令格式无效");
    }
    const workspace = normalizeWorkspace(params);

    if (type === "createSession") {
      const requestedSessionId =
        readNonEmptyString(payload.sessionId) ?? readNonEmptyString(envelope.sessionId);
      return handleCreateSessionCommand({
        commandId,
        payload,
        requestedSessionId,
        workspace,
      });
    }

    const sessionId = readNonEmptyString(envelope.sessionId);
    if (!sessionId) {
      return rejectedAck(commandId, 0, "witcode.invalid_payload", "命令缺少会话 ID");
    }
    const session = getOrCreateSession(sessionId, workspace);

    switch (type) {
      case "sendText":
        return handleSendTextCommand(session, commandId, payload);
      case "stop":
        return handleStopCommand(session, commandId);
      case "resolveInteraction":
        return handleResolveInteractionCommand(session, commandId, clientId, payload);
      case "renameSession":
        return handleRenameSessionCommand(session, commandId, payload);
      case "deleteSession":
        // Draft prewarm cleanup. WitCode does not delete Rust session logs yet;
        // accept as a no-op so UI cleanup never surfaces an error.
        return makeAck(commandId, "accepted", Math.max(0, session.revision));
      case "setFollowupMode":
        return handleSetFollowupModeCommand(session, commandId, payload);
      case "switchCollaborationMode":
        return handleSwitchCollaborationModeCommand(session, commandId, payload);
      case "switchModelConfig":
        return rejectedAck(
          commandId,
          session.revision,
          "witcode.unsupported",
          "当前 WitCode 后端暂不支持会话内切换模型，请在设置中修改默认模型",
        );
      case "compact":
        return rejectedAck(
          commandId,
          session.revision,
          "witcode.unsupported",
          "当前 WitCode 后端暂不支持压缩会话",
        );
      case "snoozeInteractionAutoResolution":
        return rejectedAck(
          commandId,
          session.revision,
          "witcode.unsupported",
          "当前 WitCode 后端暂不支持忽略审批提示",
        );
      default:
        return rejectedAck(
          commandId,
          session.revision,
          "witcode.unsupported",
          "当前 WitCode 后端暂不支持该操作",
        );
    }
  }

  // ── query methods ──

  async function queryConversationCommandsV4(
    params: CommandsQueryParams,
  ): Promise<CommandsQueryResult> {
    assertAlive();
    const rawCommands = Array.isArray(params?.commands) ? params.commands : [];
    const results: CommandsQueryResult["results"] = [];
    for (const item of rawCommands.slice(0, 64)) {
      if (!isRecord(item)) continue;
      const commandId = readString(item.commandId)?.trim() ?? "";
      if (!commandId) continue;
      results.push({
        key: {
          sessionId: readString(item.sessionId) ?? null,
          commandId,
        },
        result: "unknown",
      });
    }
    return { results };
  }

  function readQuerySession(params: AgentWorkspaceTarget & { sessionId?: string }): SessionRecord | null {
    const sessionId = readNonEmptyString(params?.sessionId);
    if (!sessionId) return null;
    return sessions.get(sessionId) ?? null;
  }

  async function conversationRowsRangeV4(
    params: RowsRangeParams,
  ): Promise<V4ConversationRowsRangeResult> {
    assertAlive();
    const session = readQuerySession(params);
    return {
      rows: [],
      atSeq: session?.state?.lastSeq ?? 0,
      atRevision: session ? Math.max(0, session.revision) : 0,
      atLogEpoch: V4_LOG_EPOCH,
      hasMore: false,
    };
  }

  async function conversationPlansV4(params: PlansParams): Promise<V4ConversationPlansResult> {
    assertAlive();
    const session = readQuerySession(params);
    return {
      plans: [],
      atSeq: session?.state?.lastSeq ?? 0,
      atLogEpoch: V4_LOG_EPOCH,
    };
  }

  // ── conversation subscription surface ──

  function disposeConversationSubscription(subscription: ConversationSubscription): void {
    if (subscription.disposed) return;
    subscription.disposed = true;
    if (subscription.emitTimer !== null) {
      clearTimeout(subscription.emitTimer);
      subscription.emitTimer = null;
    }
    conversationSubscriptions.delete(subscription.subscriptionId);
    if (pendingConversationFrames.length > 0) {
      pendingConversationFrames = pendingConversationFrames.filter(
        (pending) => pending.frame.subscriptionId !== subscription.subscriptionId,
      );
    }
    const session = sessions.get(subscription.sessionId);
    if (!session) return;
    session.activeSubscriptions.delete(subscription);
    if (session.activeSubscriptions.size === 0) {
      closeSessionProjection(session);
    }
  }

  async function subscribeConversationV4(
    params: ConversationSubscriptionParams,
  ): Promise<V4ConversationSubscribeResult> {
    assertAlive();
    const sessionId = readNonEmptyString(params?.sessionId);
    if (!sessionId) throw new Error("订阅会话失败：缺少会话 ID");
    const workspace = requireWorkspace(params, "订阅会话");
    const session = getOrCreateSession(sessionId, workspace);
    await ensureProjectionReady(session);

    for (const existing of Array.from(session.activeSubscriptions)) {
      disposeConversationSubscription(existing);
    }

    const subscriptionId = `sub-${randomUuid()}`;
    const subscription: ConversationSubscription = {
      subscriptionId,
      sessionId,
      workspace: { ...session.workspace },
      seq: 0,
      nextOrdinal: 1,
      emitTimer: null,
      disposed: false,
      initialEmitted: false,
      forcedDeliveryKind: null,
    };
    session.activeSubscriptions.add(subscription);
    conversationSubscriptions.set(subscriptionId, subscription);
    scheduleConversationEmit(session, subscription, true);
    return {
      ack: {
        subscriptionId,
        mode: "snapshot",
        logEpoch: V4_LOG_EPOCH,
      },
    };
  }

  async function resyncConversationV4(
    params: ConversationResyncParams,
  ): Promise<V4ConversationResyncResult> {
    assertAlive();
    const subscriptionId = readNonEmptyString(params?.subscriptionId);
    if (!subscriptionId) throw new Error("恢复会话订阅失败：缺少订阅 ID");
    const subscription = conversationSubscriptions.get(subscriptionId);
    if (!subscription || subscription.disposed) {
      throw new Error("恢复会话订阅失败：订阅不存在或已失效");
    }
    const session = sessions.get(subscription.sessionId);
    if (!session) throw new Error("恢复会话订阅失败：会话不存在");

    try {
      if (session.state) {
        await refreshSessionProjection(session);
      } else {
        await ensureProjectionReady(session);
      }
    } catch {
      // Fall through: a recovery snapshot from cached state is still emitted.
    }
    if (!session.state) {
      // Guarantee a valid recovery frame even if the backend refresh failed.
      const now = Date.now();
      session.state = {
        sessionId: session.sessionId,
        status: "idle",
        messages: [],
        lastSeq: 0,
      };
      session.stateSignature = JSON.stringify({
        status: "idle",
        lastSeq: 0,
        messages: [],
      });
      session.revision = Math.max(1, session.revision);
      session.timestampBase = session.timestampBase || now;
    }
    if (subscription.disposed) {
      throw new Error("恢复会话订阅失败：订阅已取消");
    }
    subscription.forcedDeliveryKind = "recovery";
    scheduleConversationEmit(session, subscription, true);
    return {
      ack: {
        subscriptionId: subscription.subscriptionId,
        mode: "snapshot",
        logEpoch: V4_LOG_EPOCH,
      },
    };
  }

  async function unsubscribeConversationV4(
    params: ConversationUnsubscribeParams,
  ): Promise<void> {
    const subscriptionId = readNonEmptyString(params?.subscriptionId);
    if (!subscriptionId) return;
    const subscription = conversationSubscriptions.get(subscriptionId);
    if (subscription) disposeConversationSubscription(subscription);
  }

  // ── sessions-index subscription surface ──

  function disposeSessionsIndexSubscription(subscription: SessionsIndexSubscription): void {
    if (subscription.disposed) return;
    subscription.disposed = true;
    if (subscription.emitTimer !== null) {
      clearTimeout(subscription.emitTimer);
      subscription.emitTimer = null;
    }
    sessionsIndexSubscriptions.delete(subscription.subscriptionId);
    if (pendingSessionsIndexFrames.length > 0) {
      pendingSessionsIndexFrames = pendingSessionsIndexFrames.filter(
        (pending) => pending.frame.subscriptionId !== subscription.subscriptionId,
      );
    }
  }

  async function subscribeSessionsIndexV4(
    params: SessionsIndexSubscribeParams,
  ): Promise<V4SessionsIndexSubscribeResult> {
    assertAlive();
    await ensureEventListeners();
    const workspace = requireWorkspace(params, "订阅会话列表");
    const workspaceId = workspaceKey(workspace);
    if (!workspaceId) throw new Error("订阅会话列表失败：缺少工作区标识");
    await fetchSessionListFresh();

    for (const existing of Array.from(sessionsIndexSubscriptions.values())) {
      if (existing.workspaceId === workspaceId) {
        disposeSessionsIndexSubscription(existing);
      }
    }

    const subscriptionId = `index-${randomUuid()}`;
    const subscription: SessionsIndexSubscription = {
      subscriptionId,
      workspaceId,
      workspace: { ...workspace },
      seq: 0,
      nextOrdinal: 1,
      emitTimer: null,
      disposed: false,
      initialEmitted: false,
      forcedDeliveryKind: null,
    };
    sessionsIndexSubscriptions.set(subscriptionId, subscription);
    scheduleSessionsIndexEmit(subscription, true);
    return {
      ack: {
        subscriptionId,
        mode: "snapshot",
        logEpoch: V4_LOG_EPOCH,
      },
    };
  }

  async function resyncSessionsIndexV4(
    params: ConversationResyncParams,
  ): Promise<V4ConversationResyncResult> {
    assertAlive();
    const subscriptionId = readNonEmptyString(params?.subscriptionId);
    if (!subscriptionId) throw new Error("恢复会话列表订阅失败：缺少订阅 ID");
    const subscription = sessionsIndexSubscriptions.get(subscriptionId);
    if (!subscription || subscription.disposed) {
      throw new Error("恢复会话列表订阅失败：订阅不存在或已失效");
    }
    try {
      await fetchSessionListFresh();
    } catch {
      // Keep the cached list and still deliver a recovery snapshot.
    }
    if (subscription.disposed) {
      throw new Error("恢复会话列表订阅失败：订阅已取消");
    }
    if (!sessionListCache) sessionListCache = [];
    subscription.forcedDeliveryKind = "recovery";
    scheduleSessionsIndexEmit(subscription, true);
    return {
      ack: {
        subscriptionId: subscription.subscriptionId,
        mode: "snapshot",
        logEpoch: V4_LOG_EPOCH,
      },
    };
  }

  async function unsubscribeSessionsIndexV4(
    params: ConversationUnsubscribeParams,
  ): Promise<void> {
    const subscriptionId = readNonEmptyString(params?.subscriptionId);
    if (!subscriptionId) return;
    const subscription = sessionsIndexSubscriptions.get(subscriptionId);
    if (subscription) disposeSessionsIndexSubscription(subscription);
  }

  // ── lifecycle / handshake / cleanup ──

  async function initialize(
    params?: AgentWorkspaceTarget,
  ): Promise<{ available: boolean; workspaceKey: string }> {
    assertAlive();
    const workspace = normalizeWorkspace(params);
    return { available: true, workspaceKey: workspaceKey(workspace) };
  }

  async function syncAppRuntimePreferences(): Promise<void> {}
  async function syncDynamicWorkflowUserMode(): Promise<void> {}

  async function getWorkspaceRuntimeIdentity(params?: AgentWorkspaceTarget) {
    const workspace = normalizeWorkspace(params);
    const key = workspaceKey(workspace);
    return { generation: 1, identity: key, workspaceKey: key };
  }

  async function supportsConversationQuoteComment(): Promise<boolean> {
    return false;
  }

  async function disposeWorkspace(params?: AgentWorkspaceTarget): Promise<void> {
    const workspace = normalizeWorkspace(params);
    for (const subscription of Array.from(conversationSubscriptions.values())) {
      if (workspaceMatches(subscription.workspace, workspace)) {
        disposeConversationSubscription(subscription);
      }
    }
    for (const subscription of Array.from(sessionsIndexSubscriptions.values())) {
      if (workspaceMatches(subscription.workspace, workspace)) {
        disposeSessionsIndexSubscription(subscription);
      }
    }
    for (const session of sessions.values()) {
      if (session.activeSubscriptions.size === 0 && workspaceMatches(session.workspace, workspace)) {
        closeSessionProjection(session);
      }
    }
  }

  function disposeAll(): void {
    if (disposed) return;
    disposed = true;
    for (const subscription of Array.from(conversationSubscriptions.values())) {
      disposeConversationSubscription(subscription);
    }
    conversationSubscriptions.clear();
    for (const subscription of Array.from(sessionsIndexSubscriptions.values())) {
      disposeSessionsIndexSubscription(subscription);
    }
    sessionsIndexSubscriptions.clear();
    if (sessionsIndexRefreshTimer !== null) {
      clearTimeout(sessionsIndexRefreshTimer);
      sessionsIndexRefreshTimer = null;
    }
    for (const session of sessions.values()) {
      closeSessionProjection(session);
      session.pendingApprovals.clear();
      session.acceptedUserCommands = [];
      session.userCommandIdByMessageId.clear();
    }
    sessions.clear();
    pendingConversationFrames = [];
    pendingSessionsIndexFrames = [];
    conversationFrameListeners.clear();
    sessionsIndexFrameListeners.clear();
    const callbacks = unlistenCallbacks;
    unlistenCallbacks = [];
    for (const off of callbacks) {
      try {
        off();
      } catch {
        // ignore
      }
    }
    eventListenersReady = false;
    eventListenersPromise = null;
    sessionListCache = null;
  }

  // ── assemble service object ──

  function createEmptyEvent<T>(): FrameEvent<T> {
    return () => ({ dispose() {} });
  }

  const core: Record<string, unknown> = {
    initialize,
    syncAppRuntimePreferences,
    syncDynamicWorkflowUserMode,
    getWorkspaceRuntimeIdentity,
    supportsConversationQuoteComment,
    hasActiveCuaOperationTurn: () => false,
    helloConversationV4: async () => buildHelloMessage(Date.now(), connectionId),
    initializeConversationV4: async (clientHello: unknown) => {
      assertAlive();
      try {
        clientHelloSchema.parse(clientHello);
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        throw new Error(`握手失败：客户端 hello 格式无效（${message}）`);
      }
    },

    subscribeConversationV4,
    resyncConversationV4,
    unsubscribeConversationV4,
    sendConversationCommandV4,
    queryConversationCommandsV4,
    conversationRowsRangeV4,
    conversationPlansV4,
    conversationWorkflowRunsV4: async () => ({ runs: [] }),
    conversationWorkflowRunEventsV4: async () => ({ events: [], hasMore: false }),
    conversationFileChangesV4: async () => ({
      files: 0,
      additions: 0,
      deletions: 0,
      items: [],
    }),
    conversationFileRewindPreviewV4: async () => ({
      canApply: false,
      ignoredFiles: [],
      safeFiles: [],
      unsafeFiles: [],
    }),

    getSessionLifecycle: async () => null,
    onDynamicSessionLifecycle: (_params?: AgentWorkspaceTarget) => createEmptyEvent(),
    onDynamicConversationFrame: (params: AgentWorkspaceTarget) =>
      createConversationFrameEvent(params),
    onDynamicLocalTtftFacts: (_params?: AgentWorkspaceTarget) => createEmptyEvent(),
    onAgentRuntimeRestarted: (_listener: unknown) => ({ dispose() {} }),
    onAgentRuntimeLifecycle: (_listener: unknown) => ({ dispose() {} }),

    subscribeSessionsIndexV4,
    resyncSessionsIndexV4,
    unsubscribeSessionsIndexV4,
    onDynamicSessionsIndexFrame: (params: AgentWorkspaceTarget) =>
      createSessionsIndexFrameEvent(params),

    disposeWorkspace,
    disposeAll,
  };

  const emptyEvent: FrameEvent<unknown> = () => ({ dispose() {} });
  const fallbackCache = new Map<string, unknown>();
  function fallbackForProperty(property: string): unknown {
    if (property === "then" || property === "toJSON") return undefined;
    const cached = fallbackCache.get(property);
    if (cached !== undefined) return cached;
    let fallback: unknown;
    if (/^onDynamic[A-Z]/u.test(property)) {
      fallback = () => emptyEvent;
    } else if (/^on[A-Z]/u.test(property)) {
      fallback = emptyEvent;
    } else if (/^supports[A-Z]/u.test(property)) {
      fallback = async () => false;
    } else {
      fallback = async () => {
        throw new Error(`当前 WitCode 后端暂不支持该操作（${property}）`);
      };
    }
    fallbackCache.set(property, fallback);
    return fallback;
  }

  const service = new Proxy(core, {
    get(target, property, receiver) {
      if (typeof property !== "string") return Reflect.get(target, property, receiver);
      if (property === "then" || property === "toJSON") return undefined;
      if (Object.prototype.hasOwnProperty.call(target, property)) {
        return target[property];
      }
      if (property in Object.prototype) {
        return Reflect.get(target, property, receiver);
      }
      return fallbackForProperty(property);
    },
    has(target, property) {
      if (typeof property !== "string") return Reflect.has(target, property);
      return Object.prototype.hasOwnProperty.call(target, property) || !property.startsWith("_");
    },
  });

  // Attach backend event listeners eagerly so approvals/stream events that
  // arrive before the first conversation subscribe are not lost.
  void ensureEventListeners();

  return service as unknown as IServiceAccessor["zcodeAgentService"];
}
