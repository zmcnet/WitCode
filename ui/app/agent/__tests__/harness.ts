import {
  conversationTopicWireFrameSchema,
  sessionsIndexTopicWireFrameSchema,
  type CommandEnvelope,
  type ConversationSnapshot,
  type ConversationTopicWireCandidate,
  type SessionsIndexSnapshot,
  type SessionsIndexTopicWireCandidate,
  type TopicFrameDeliveryKind,
} from "@zcode/shared/zcode-protocol-v4";
import type { AgentBridge, AgentChannel } from "../bridge.js";

export type RawProjectionStatus = "idle" | "running" | "closed";

export interface RawProjectionMessage {
  id: string;
  role: "user" | "assistant" | "tool";
  content: string;
  tool_calls: Array<{ call_id: string; name: string; args: unknown }>;
  tool_call_id: string | null;
}

export interface RawProjectionState {
  session_id: string;
  status: RawProjectionStatus;
  messages: RawProjectionMessage[];
  inbox: unknown[];
  last_seq: number;
}

export interface MockProjectionSession {
  gen: number;
  rev: number;
  state: RawProjectionState;
  channel: AgentChannel<unknown> | null;
}

export interface InvocationRecord {
  command: string;
  args: Record<string, unknown> | undefined;
}

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

export function rawUserMessage(index: number, content: string): RawProjectionMessage {
  return { id: `m:${index}`, role: "user", content, tool_calls: [], tool_call_id: null };
}

export function rawAssistantMessage(
  index: number,
  content: string,
  calls: Array<{ callId: string; name: string; args: unknown }> = [],
): RawProjectionMessage {
  return {
    id: `m:${index}`,
    role: "assistant",
    content,
    tool_calls: calls.map((call) => ({
      call_id: call.callId,
      name: call.name,
      args: call.args,
    })),
    tool_call_id: null,
  };
}

export function rawToolMessage(
  index: number,
  toolCallId: string,
  content: string,
): RawProjectionMessage {
  return {
    id: `m:${index}`,
    role: "tool",
    content,
    tool_calls: [],
    tool_call_id: toolCallId,
  };
}

export interface HarnessOptions {
  workspacePath?: string;
  settings?: unknown;
}

export function createHarness(options: HarnessOptions = {}) {
  const invocations: InvocationRecord[] = [];
  const approvalAnswers: Array<Record<string, unknown>> = [];
  const submittedIntents: Array<{ sessionId: string; intent: Record<string, unknown> }> = [];
  const eventHandlers = new Map<string, Set<(envelope: { payload: unknown }) => void>>();
  const channels: AgentChannel<unknown>[] = [];
  const unlistenCallbacks: Array<() => void> = [];
  const mockSessions = new Map<string, MockProjectionSession>();
  const customHandlers = new Map<string, (args: Record<string, unknown> | undefined) => unknown>();

  let sessionList: unknown[] = [];
  let settingsRaw: unknown = options.settings ?? {
    active_provider: "p1",
    providers: [
      { id: "p1", model: "m1", display_name: "Provider 1", protocol: "openai_compatible" },
    ],
  };
  let submitError: string | null = null;
  let approvalError: string | null = null;
  let sessionListError: string | null = null;
  let unlistenCalls = 0;

  function requireSession(sessionId: string): MockProjectionSession {
    const session = mockSessions.get(sessionId);
    if (!session) throw new Error(`session is not open: ${sessionId}`);
    return session;
  }

  function snapshotOf(session: MockProjectionSession) {
    return { gen: session.gen, rev: session.rev, state: clone(session.state) };
  }

  function seedSession(
    sessionId: string,
    init: Partial<Pick<RawProjectionState, "status" | "messages" | "last_seq">> = {},
  ): MockProjectionSession {
    const messages = clone(init.messages ?? []);
    const session: MockProjectionSession = {
      gen: 1,
      rev: 1,
      state: {
        session_id: sessionId,
        status: init.status ?? "idle",
        messages,
        inbox: [],
        last_seq: init.last_seq ?? messages.length,
      },
      channel: null,
    };
    mockSessions.set(sessionId, session);
    return session;
  }

  function updateSession(
    sessionId: string,
    patch: Partial<Pick<RawProjectionState, "status" | "messages" | "last_seq">>,
  ): MockProjectionSession {
    const session = requireSession(sessionId);
    session.state = { ...session.state, ...clone(patch) };
    session.rev += 1;
    return session;
  }

  function notifyDelta(sessionId: string): void {
    const session = requireSession(sessionId);
    session.channel?.onmessage?.({
      type: "delta",
      gen: session.gen,
      base_rev: Math.max(0, session.rev - 1),
      patch: [],
    });
  }

  function emit(event: string, payload: unknown): void {
    for (const handler of [...(eventHandlers.get(event) ?? [])]) {
      handler({ payload });
    }
  }

  const bridge: AgentBridge = {
    invoke: async <T = unknown>(
      command: string,
      args?: Record<string, unknown>,
    ): Promise<T> => {
      invocations.push({ command, args });
      const custom = customHandlers.get(command);
      if (custom) return (await custom(args)) as T;
      switch (command) {
        case "settings_get":
          return clone(settingsRaw) as T;
        case "projection_open": {
          const sessionId = typeof args?.sessionId === "string" ? args.sessionId : "";
          if (!sessionId) throw new Error("invalid session id: ");
          let session = mockSessions.get(sessionId);
          if (!session) {
            session = seedSession(sessionId);
          }
          return snapshotOf(session) as T;
        }
        case "projection_snapshot": {
          const sessionId = typeof args?.sessionId === "string" ? args.sessionId : "";
          return snapshotOf(requireSession(sessionId)) as T;
        }
        case "projection_subscribe": {
          const sessionId = typeof args?.sessionId === "string" ? args.sessionId : "";
          const session = requireSession(sessionId);
          const channel = args?.channel as AgentChannel<unknown>;
          session.channel = channel;
          const snapshot = snapshotOf(session);
          channel.onmessage?.({ type: "snapshot", ...snapshot });
          return null as T;
        }
        case "submit_intent": {
          if (submitError) throw new Error(submitError);
          const sessionId = typeof args?.sessionId === "string" ? args.sessionId : "";
          const intent =
            args?.intent && typeof args.intent === "object"
              ? (args.intent as Record<string, unknown>)
              : {};
          submittedIntents.push({ sessionId, intent });
          if (intent.type === "send_message") {
            const text = typeof intent.text === "string" ? intent.text : "";
            if (!text.trim()) throw new Error("message text must not be empty");
            const session = requireSession(sessionId);
            session.state.messages.push({
              id: `m:${session.state.messages.length}`,
              role: "user",
              content: text,
              tool_calls: [],
              tool_call_id: null,
            });
            session.state.last_seq += 1;
            session.rev += 1;
            return { kind: "message_appended", seq: session.state.last_seq } as T;
          }
          if (intent.type === "cancel_run") {
            return { kind: "cancel_requested" } as T;
          }
          if (intent.type === "resync") {
            const session = requireSession(sessionId);
            return { kind: "resynced", gen: session.gen, rev: session.rev } as T;
          }
          throw new Error(`unsupported mock intent: ${String(intent.type)}`);
        }
        case "approval_answer": {
          if (approvalError) throw new Error(approvalError);
          approvalAnswers.push(clone(args ?? {}));
          return null as T;
        }
        case "session_list": {
          if (sessionListError) throw new Error(sessionListError);
          return clone(sessionList) as T;
        }
        default:
          throw new Error(`mock bridge does not handle command: ${command}`);
      }
    },
    listen: async <T = unknown>(
      event: string,
      handler: (envelope: { payload: T }) => void,
    ) => {
      let set = eventHandlers.get(event);
      if (!set) {
        set = new Set();
        eventHandlers.set(event, set);
      }
      const wrapped = handler as unknown as (envelope: { payload: unknown }) => void;
      set.add(wrapped);
      const off = () => {
        unlistenCalls += 1;
        set?.delete(wrapped);
      };
      unlistenCallbacks.push(off);
      return off;
    },
    createChannel: <T,>() => {
      let onmessage: ((message: T) => void) | null = null;
      const channel = {
        get onmessage() {
          return onmessage;
        },
        set onmessage(next: ((message: T) => void) | null) {
          onmessage = next;
        },
      };
      channels.push(channel as unknown as AgentChannel<unknown>);
      return channel as unknown as AgentChannel<T>;
    },
  };

  return {
    bridge,
    invocations,
    approvalAnswers,
    submittedIntents,
    channels,
    mockSessions,
    get unlistenCalls() {
      return unlistenCalls;
    },
    listenerCount(event: string): number {
      return eventHandlers.get(event)?.size ?? 0;
    },
    seedSession,
    updateSession,
    notifyDelta,
    emit,
    setSessionList(entries: unknown[]): void {
      sessionList = entries;
    },
    setSettings(raw: unknown): void {
      settingsRaw = raw;
    },
    setSubmitError(message: string | null): void {
      submitError = message;
    },
    setApprovalError(message: string | null): void {
      approvalError = message;
    },
    setSessionListError(message: string | null): void {
      sessionListError = message;
    },
    onCommand(command: string, handler: (args: Record<string, unknown> | undefined) => unknown): void {
      customHandlers.set(command, handler);
    },
    invocationCount(command: string): number {
      return invocations.filter((entry) => entry.command === command).length;
    },
    lastInvocation(command: string): InvocationRecord | undefined {
      return [...invocations].reverse().find((entry) => entry.command === command);
    },
  };
}

export type MockHarness = ReturnType<typeof createHarness>;

let commandCounter = 0;

export function makeEnvelope(
  type: string,
  sessionId: string | null,
  payload: Record<string, unknown>,
  options: { commandId?: string; clientId?: string } = {},
): CommandEnvelope {
  commandCounter += 1;
  return {
    workspace: undefined,
    commandId: options.commandId ?? `cmd-${commandCounter}`,
    clientId: options.clientId ?? "client-1",
    sessionId,
    type,
    payload,
    issuedAt: Date.now(),
  } as unknown as CommandEnvelope;
}

export interface ParsedConversationFrame {
  topic: string;
  subscriptionId: string;
  deliveryKind: TopicFrameDeliveryKind;
  ordinal: number;
  toSeq: number;
  snapshot: ConversationSnapshot;
}

export function parseConversationFrame(
  candidate: ConversationTopicWireCandidate,
): ParsedConversationFrame {
  const parsed = conversationTopicWireFrameSchema.parse(candidate);
  if (parsed.kind !== "complete") throw new Error("expected complete conversation frame");
  const frame = parsed.frame;
  if (frame.payload.kind !== "snapshot") throw new Error("expected snapshot payload");
  return {
    topic: parsed.topic,
    subscriptionId: parsed.subscriptionId,
    deliveryKind: parsed.deliveryKind,
    ordinal: parsed.logicalFrameOrdinal,
    toSeq: frame.toSeq,
    snapshot: frame.payload.snapshot,
  };
}

export interface ParsedSessionsIndexFrame {
  topic: string;
  subscriptionId: string;
  deliveryKind: TopicFrameDeliveryKind;
  ordinal: number;
  toSeq: number;
  snapshot: SessionsIndexSnapshot;
}

export function parseSessionsIndexFrame(
  candidate: SessionsIndexTopicWireCandidate,
): ParsedSessionsIndexFrame {
  const parsed = sessionsIndexTopicWireFrameSchema.parse(candidate);
  if (parsed.kind !== "complete") throw new Error("expected complete sessions-index frame");
  const frame = parsed.frame;
  if (frame.payload.kind !== "snapshot") throw new Error("expected snapshot payload");
  return {
    topic: parsed.topic,
    subscriptionId: parsed.subscriptionId,
    deliveryKind: parsed.deliveryKind,
    ordinal: parsed.logicalFrameOrdinal,
    toSeq: frame.toSeq,
    snapshot: frame.payload.snapshot,
  };
}
