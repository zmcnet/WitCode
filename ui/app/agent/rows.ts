/**
 * Pure mapping from WitCode's Rust projection (`ProjectionState`) and the
 * in-memory streaming tail onto ZCode v4 conversation rows.
 */
import type {
  AssistantTextRow,
  ToolCallRow,
  TurnHeaderRow,
  UserInputRow,
} from "@zcode/shared/zcode-protocol-v4";
import {
  approvalMatchesCallName,
  type PendingApprovalRecord,
} from "./approval.js";
import type { StreamingTail } from "./streamTail.js";
import {
  isRecord,
  readFiniteNumber,
  readNonNegativeInt,
  readString,
  safeJsonStringify,
} from "./util.js";

export type ProjectionStatus = "idle" | "running" | "closed";

export interface ProjectionToolCall {
  callId: string;
  name: string;
  args: unknown;
}

export interface ProjectionMessage {
  id: string;
  role: "user" | "assistant" | "tool";
  content: string;
  toolCalls: ProjectionToolCall[];
  toolCallId: string | null;
}

export interface ProjectionState {
  sessionId: string;
  status: ProjectionStatus;
  messages: ProjectionMessage[];
  lastSeq: number;
}

export interface ProjectionSnapshotData {
  gen: number;
  rev: number;
  state: ProjectionState;
}

/** Body synthesized by Rust derive for an interrupted/missing tool result. */
export const MISSING_TOOL_RESULT_BODY = "tool result missing (interrupted)";

const PROJECTION_STATUSES: ReadonlySet<string> = new Set(["idle", "running", "closed"]);

function normalizeProjectionMessages(raw: unknown): ProjectionMessage[] | null {
  if (!Array.isArray(raw)) return null;
  const messages: ProjectionMessage[] = [];
  raw.forEach((entry, index) => {
    if (!isRecord(entry)) return;
    const role = readString(entry.role);
    if (role !== "user" && role !== "assistant" && role !== "tool") return;
    const content = readString(entry.content) ?? "";
    const toolCalls: ProjectionToolCall[] = [];
    if (Array.isArray(entry.tool_calls)) {
      entry.tool_calls.forEach((call, callIndex) => {
        if (!isRecord(call)) return;
        const callId =
          readString(call.call_id)?.trim() || `call-${index}-${callIndex}`;
        const name = readString(call.name)?.trim() || "工具";
        toolCalls.push({
          callId,
          name,
          args: call.args === undefined ? {} : call.args,
        });
      });
    }
    const toolCallId = readString(entry.tool_call_id) ?? null;
    messages.push({
      id: readString(entry.id)?.trim() || `m:${index}`,
      role,
      content,
      toolCalls,
      toolCallId,
    });
  });
  return messages;
}

/** Validates the JSON returned by `projection_open`/`projection_snapshot`. */
export function normalizeProjectionState(raw: unknown): ProjectionState | null {
  if (!isRecord(raw)) return null;
  const sessionId = readString(raw.session_id) ?? readString(raw.sessionId);
  if (!sessionId || sessionId.trim().length === 0) return null;
  const statusRaw = readString(raw.status);
  if (!statusRaw || !PROJECTION_STATUSES.has(statusRaw)) return null;
  const messages = normalizeProjectionMessages(raw.messages);
  if (!messages) return null;
  const lastSeq = readNonNegativeInt(raw.last_seq ?? raw.lastSeq, 0);
  return {
    sessionId,
    status: statusRaw as ProjectionStatus,
    messages,
    lastSeq,
  };
}

/** Validates the `{gen, rev, state}` snapshot shape from the projection hub. */
export function normalizeProjectionSnapshot(raw: unknown): ProjectionSnapshotData | null {
  if (!isRecord(raw)) return null;
  const gen = readFiniteNumber(raw.gen);
  const rev = readFiniteNumber(raw.rev);
  if (gen === undefined || gen < 0 || rev === undefined || rev < 0) return null;
  const state = normalizeProjectionState(raw.state);
  if (!state) return null;
  return { gen: Math.trunc(gen), rev: Math.trunc(rev), state };
}

/** Counts assistant/tool messages: the baseline used to retire a streaming tail. */
export function countNonUserMessages(state: ProjectionState | null): number {
  if (!state) return 0;
  let count = 0;
  for (const message of state.messages) {
    if (message.role !== "user") count += 1;
  }
  return count;
}

export type MappedConversationRow =
  | TurnHeaderRow
  | UserInputRow
  | AssistantTextRow
  | ToolCallRow;

export interface ProjectionRowsOptions {
  /** Milliseconds of the first row; later rows advance deterministically by 1ms. */
  timestampBase?: number;
  /** Projection message id → accepted commandId for `sourceCommandId` binding. */
  userCommandIds?: ReadonlyMap<string, string>;
  /** Approvals currently waiting; matched against tool calls as `pendingApproval`. */
  pendingApprovals?: readonly PendingApprovalRecord[];
}

function createRowTimingFactory(timestampBase: number) {
  let ordinal = 0;
  return () => {
    const createdAt = timestampBase + ordinal;
    ordinal += 1;
    const rowId = ordinal;
    return { rowId, createdAt, createdAtSeq: rowId };
  };
}

/**
 * Deterministic projection → rows conversion.
 *
 * - Every user message opens a new turn (`turn-N`) with a `turnHeader` and
 *   `userInput` row.
 * - Assistant messages become `assistantText` (`complete`) plus one `toolCall`
 *   row per tool call; `tool` messages are consumed as call results instead of
 *   becoming separate rows.
 * - Leading assistant/tool messages without a user message open an implicit
 *   turn so history is never dropped.
 * - When the session is running the last turn header is `running`; otherwise
 *   headers are `completedSuccess`.
 */
export function mapProjectionToRows(
  state: ProjectionState,
  options: ProjectionRowsOptions = {},
): MappedConversationRow[] {
  const timestampBase = options.timestampBase ?? Date.now();
  const nextTiming = createRowTimingFactory(timestampBase);
  const userCommandIds = options.userCommandIds;
  const pendingApprovals = [...(options.pendingApprovals ?? [])];

  const toolResults = new Map<string, string>();
  for (const message of state.messages) {
    if (message.role !== "tool") continue;
    if (!message.toolCallId) continue;
    if (!toolResults.has(message.toolCallId)) {
      toolResults.set(message.toolCallId, message.content);
    }
  }

  const rows: MappedConversationRow[] = [];
  let turnCounter = 0;
  let currentTurnId: string | null = null;

  const openTurn = (sourceCommandId?: string): TurnHeaderRow => {
    turnCounter += 1;
    const turnId = `turn-${turnCounter}`;
    const timing = nextTiming();
    const header: TurnHeaderRow = {
      ...timing,
      kind: "turnHeader",
      turnId,
      origin: "userInput",
      state: "completedSuccess",
      startedAt: timing.createdAt,
      ...(sourceCommandId ? { sourceCommandId } : {}),
    };
    rows.push(header);
    currentTurnId = turnId;
    return header;
  };

  const ensureTurn = (): string => {
    if (currentTurnId) return currentTurnId;
    return openTurn().turnId;
  };

  for (const message of state.messages) {
    if (message.role === "user") {
      const sourceCommandId = userCommandIds?.get(message.id);
      const header = openTurn(sourceCommandId);
      const timing = nextTiming();
      const userRow: UserInputRow = {
        ...timing,
        kind: "userInput",
        turnId: header.turnId,
        origin: "realUser",
        text: message.content,
        attachments: [],
        inputOrigin: "desktop",
        ...(sourceCommandId ? { sourceCommandId } : {}),
      };
      rows.push(userRow);
      continue;
    }

    if (message.role === "tool") {
      // Tool messages are folded into the matching toolCall row's output.
      continue;
    }

    // role === "assistant"
    const turnId = ensureTurn();
    const hasVisibleText =
      message.content.trim().length > 0 || message.toolCalls.length === 0;
    if (hasVisibleText) {
      const timing = nextTiming();
      const assistantRow: AssistantTextRow = {
        ...timing,
        kind: "assistantText",
        turnId,
        text: message.content,
        state: "complete",
      };
      rows.push(assistantRow);
    }

    for (const call of message.toolCalls) {
      const timing = nextTiming();
      let matchedApproval: PendingApprovalRecord | undefined;
      const approvalIndex = pendingApprovals.findIndex((record) =>
        approvalMatchesCallName(record, call.name),
      );
      if (approvalIndex >= 0) {
        matchedApproval = pendingApprovals.splice(approvalIndex, 1)[0];
      }

      const resultText = toolResults.get(call.callId);
      const hasRealResult =
        resultText !== undefined && resultText !== MISSING_TOOL_RESULT_BODY;

      let status: ToolCallRow["status"];
      if (matchedApproval) {
        status = "pendingApproval";
      } else if (hasRealResult) {
        status = "success";
      } else if (state.status === "running") {
        status = "running";
      } else {
        status = "cancelled";
      }

      const isTerminal = status === "success" || status === "cancelled";
      const toolRow: ToolCallRow = {
        ...timing,
        kind: "toolCall",
        turnId,
        toolCallId: call.callId,
        toolName: call.name,
        status,
        inputText: safeJsonStringify(call.args),
        input: call.args,
        startedAt: timing.createdAt,
        ...(status === "success" && resultText !== undefined
          ? { output: { text: resultText } }
          : {}),
        ...(isTerminal ? { endedAt: timing.createdAt } : {}),
        ...(matchedApproval ? { approvalInteractionId: matchedApproval.interactionId } : {}),
      };
      rows.push(toolRow);
    }
  }

  if (state.status === "running") {
    for (let index = rows.length - 1; index >= 0; index -= 1) {
      const row = rows[index];
      if (row && row.kind === "turnHeader") {
        row.state = "running";
        break;
      }
    }
  }

  return rows;
}

export const TAIL_TEXT_ROW_ID_BASE = 1_000_000;
export const TAIL_TOOL_ROW_ID_BASE = 2_000_000;

/**
 * Builds the temporary streaming rows. The assistant text row uses the high
 * `1_000_000 + step` row id range so it always sorts after projection rows and
 * never collides with authoritative row ids.
 */
export function buildStreamingTailRows(
  tail: StreamingTail | null,
  now: number,
): MappedConversationRow[] {
  if (!tail) return [];
  const rows: MappedConversationRow[] = [];
  const step = Math.max(0, Math.trunc(tail.step));

  if (tail.text.length > 0) {
    const rowId = TAIL_TEXT_ROW_ID_BASE + step;
    rows.push({
      rowId,
      turnId: tail.turnId,
      createdAt: now,
      createdAtSeq: rowId,
      kind: "assistantText",
      text: tail.text,
      state: "streaming",
    });
  }

  const sortedCalls = [...tail.toolCalls].sort((left, right) => left.index - right.index);
  for (const call of sortedCalls) {
    if (!call.name && call.args.length === 0) continue;
    const callIndex = Math.max(0, Math.trunc(call.index));
    const rowId = TAIL_TOOL_ROW_ID_BASE + step * 1000 + callIndex;
    rows.push({
      rowId,
      turnId: tail.turnId,
      createdAt: now,
      createdAtSeq: rowId,
      kind: "toolCall",
      toolCallId: `stream-${tail.turnId}-${step}-${callIndex}`,
      toolName: call.name?.trim() || "工具",
      status: "inputStreaming",
      inputText: call.args,
      startedAt: now,
    });
  }

  return rows;
}
