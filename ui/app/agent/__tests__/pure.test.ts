import { describe, expect, it } from "vitest";
import {
  conversationSnapshotSchema,
  conversationTopicFrameSchema,
  conversationTopicWireFrameSchema,
  helloMessageSchema,
  pendingInteractionSchema,
  sessionsIndexSnapshotSchema,
  sessionsIndexTopicWireFrameSchema,
  type ConversationTopicFrame,
  type ConversationTopicWireFrame,
  type SessionsIndexTopicWireFrame,
} from "@zcode/shared/zcode-protocol-v4";
import {
  PERMISSION_OPTIONS,
  buildPendingApprovalRecord,
  buildPendingInteractions,
  normalizeApprovalRequest,
  resolvePermissionAnswer,
} from "../approval.js";
import {
  buildConversationSnapshot,
  parseProviderDefaults,
  readModelSelection,
} from "../snapshot.js";
import {
  buildConversationWireFrame,
  buildHelloMessage,
  buildSessionsIndexSnapshot,
  buildSessionsIndexWireFrame,
} from "../snapshot.js";
import {
  MISSING_TOOL_RESULT_BODY,
  buildStreamingTailRows,
  mapProjectionToRows,
  normalizeProjectionSnapshot,
  normalizeProjectionState,
  type ProjectionMessage,
  type ProjectionState,
} from "../rows.js";
import {
  applyStreamDelta,
  applyStreamEnd,
  normalizeStreamDelta,
  normalizeStreamEnd,
  type StreamingTail,
} from "../streamTail.js";
import { isUuid } from "../util.js";

const user = (index: number, content: string): ProjectionMessage => ({
  id: `m:${index}`,
  role: "user",
  content,
  toolCalls: [],
  toolCallId: null,
});

const assistant = (
  index: number,
  content: string,
  calls: Array<{ callId: string; name: string; args: unknown }> = [],
): ProjectionMessage => ({
  id: `m:${index}`,
  role: "assistant",
  content,
  toolCalls: calls,
  toolCallId: null,
});

const tool = (index: number, toolCallId: string, content: string): ProjectionMessage => ({
  id: `m:${index}`,
  role: "tool",
  content,
  toolCalls: [],
  toolCallId,
});

const approvalRaw = {
  session_id: "session-1",
  item_id: "corr-1",
  correlation_id: "corr-1",
  agent_id: "main",
  reason: "需要执行命令",
  args_hash: "abc",
  kind: "command",
  title: "命令审批",
  risk_level: "high",
  actions: ["approve", "approve_for_session", "deny", "abort"],
  command: { argv: ["ls", "-la"], cwd: "C:/dev/demo" },
  edit: null,
  delete: null,
  mcp: null,
};

describe("hello handshake", () => {
  it("builds a schema-valid desktop-continuous hello with independentPlanState", () => {
    const hello = buildHelloMessage(1_700_000_000_000, "witcode-conn-1");
    const parsed = helloMessageSchema.parse(hello);
    expect(parsed.kind).toBe("hello");
    expect(parsed.protocolVersion).toBe(3);
    expect(parsed.connectionId).toBe("witcode-conn-1");
    expect(parsed.clientMode).toBe("desktop-continuous");
    expect(parsed.deliveryProfile).toBe("continuous");
    expect(parsed.capabilities.independentPlanState).toBe(true);
    expect(parsed.capabilities.nativeDialogs).toBe(false);
    expect(parsed.capabilities.compression).toBe("none");
    expect(parsed.auth).toEqual({});
  });

  it("generates a uuid connection id when none is supplied", () => {
    const hello = helloMessageSchema.parse(buildHelloMessage());
    expect(isUuid(hello.connectionId.replace(/^witcode-/u, ""))).toBe(true);
  });
});

describe("approval mapping", () => {
  it("normalizes command approvals and produces a schema-valid pending interaction", () => {
    const payload = normalizeApprovalRequest(approvalRaw);
    expect(payload).not.toBeNull();
    if (!payload) return;
    const record = buildPendingApprovalRecord(payload, 1234);
    expect(record.toolName).toBe("shell_exec");
    const interactions = buildPendingInteractions([record]);
    expect(interactions).toHaveLength(1);
    const interaction = pendingInteractionSchema.parse(interactions[0]);
    expect(interaction.interactionId).toBe("corr-1");
    expect(interaction.kind).toBe("permission");
    expect(interaction.anchorRowId).toBeNull();
    expect(interaction.createdAt).toBe(1234);
    if (interaction.payload.kind !== "permission") throw new Error("unexpected kind");
    expect(interaction.payload.toolCallId).toBe("corr-1");
    expect(interaction.payload.toolName).toBe("shell_exec");
    expect(interaction.payload.freeText).toBe(true);
    expect(interaction.payload.options.map((option) => option.optionId)).toEqual(
      PERMISSION_OPTIONS.map((option) => option.optionId),
    );
    expect(interaction.payload.summary).toContain("ls -la");
    expect(interaction.payload.summary).toContain("C:/dev/demo");
    expect(interaction.payload.summary).toContain("风险：高");
    expect(interaction.payload.summary).toContain("需要执行命令");
    const detail = interaction.payload.detail as Record<string, unknown>;
    expect(detail.kind).toBe("command");
    expect(detail.riskLevel).toBe("high");
    expect(detail.toolName).toBe("shell_exec");
    expect(detail.input).toEqual({ command: "ls -la", cwd: "C:/dev/demo" });
  });

  it("maps edit / delete / mcp approval kinds and rejects malformed payloads", () => {
    expect(normalizeApprovalRequest({})).toBeNull();
    expect(normalizeApprovalRequest({ session_id: "s", correlation_id: "" })).toBeNull();

    const edit = normalizeApprovalRequest({
      ...approvalRaw,
      kind: "edit",
      title: "写入文件：src/main.ts",
      risk_level: "medium",
      command: null,
      edit: { path: "src/main.ts", diff: "+console.log(1)" },
      actions: ["approve", "deny"],
    });
    expect(edit?.kind).toBe("edit");
    const editRecord = buildPendingApprovalRecord(edit!, 10);
    expect(editRecord.toolName).toBe("write_file");
    expect(editRecord.request.title).toBe("写入文件：src/main.ts");

    const del = normalizeApprovalRequest({
      ...approvalRaw,
      kind: "delete",
      title: "删除文件：a.txt",
      risk_level: "critical",
      command: null,
      delete: { paths: ["a.txt", "b.txt"] },
    });
    expect(buildPendingApprovalRecord(del!, 10).toolName).toBe("delete_file");

    const mcp = normalizeApprovalRequest({
      ...approvalRaw,
      kind: "mcp",
      title: "调用工具：search_docs",
      risk_level: "low",
      command: null,
      mcp: { server_id: "tool", tool_name: "search_docs", args: { q: "abc" } },
    });
    expect(buildPendingApprovalRecord(mcp!, 10).toolName).toBe("search_docs");
    expect(buildPendingApprovalRecord(mcp!, 10).request.kind).toBe("mcp");
  });

  it("maps closed-set permission answers and rejects unknown options", () => {
    expect(resolvePermissionAnswer({ optionId: "approve" })).toEqual({
      optionId: "approve",
      decision: "approve",
    });
    expect(resolvePermissionAnswer({ optionId: "approve_for_session" })).toEqual({
      optionId: "approve_for_session",
      decision: "approve_for_session",
      scope: "session",
    });
    expect(resolvePermissionAnswer({ optionId: "deny", freeText: "不要执行" })).toEqual({
      optionId: "deny",
      decision: "deny",
      reason: "不要执行",
    });
    expect(resolvePermissionAnswer({ optionId: "abort" })).toEqual({
      optionId: "abort",
      decision: "abort",
    });
    expect(() => resolvePermissionAnswer({ optionId: "always" })).toThrow("未知的审批选项");
    expect(() => resolvePermissionAnswer({})).toThrow("optionId");
    expect(() => resolvePermissionAnswer(null)).toThrow("格式无效");
  });
});

describe("streaming tail", () => {
  it("accumulates text deltas and resets when the turn/step changes", () => {
    const first = normalizeStreamDelta({
      sessionId: "s1",
      turnId: "turn-1",
      step: 0,
      textDelta: "Hel",
    });
    expect(first).not.toBeNull();
    let tail = applyStreamDelta(null, first!, 2);
    expect(tail).toEqual({
      turnId: "turn-1",
      step: 0,
      text: "Hel",
      toolCalls: [],
      baselineMessageCount: 2,
      completed: false,
    });
    tail = applyStreamDelta(tail, { ...first!, textDelta: "lo" }, 99);
    expect(tail.text).toBe("Hello");
    expect(tail.baselineMessageCount).toBe(2);

    const nextStep = normalizeStreamDelta({
      sessionId: "s1",
      turnId: "turn-1",
      step: 1,
      textDelta: "next",
    })!;
    const reset = applyStreamDelta(tail, nextStep, 3);
    expect(reset.text).toBe("next");
    expect(reset.step).toBe(1);
    expect(reset.baselineMessageCount).toBe(3);
    expect(reset.completed).toBe(false);
  });

  it("accumulates tool argument deltas per index", () => {
    const toolDelta = normalizeStreamDelta({
      sessionId: "s1",
      turnId: "t",
      step: 0,
      toolCallIndex: 0,
      toolName: "shell_exec",
      toolArgsDelta: '{"argv":["l',
    })!;
    let tail: StreamingTail | null = applyStreamDelta(null, toolDelta, 0);
    tail = applyStreamDelta(
      tail,
      normalizeStreamDelta({
        sessionId: "s1",
        turnId: "t",
        step: 0,
        toolCallIndex: 0,
        toolArgsDelta: 's"]}',
      })!,
      0,
    );
    expect(tail.text).toBe("");
    expect(tail.toolCalls).toEqual([
      { index: 0, name: "shell_exec", args: '{"argv":["ls"]}' },
    ]);
  });

  it("keeps the tail after stream-end(completed) and clears it on cancelled/error", () => {
    const endCompleted = normalizeStreamEnd({ sessionId: "s1", turnId: "turn-1", reason: "completed" })!;
    const endCancelled = normalizeStreamEnd({ sessionId: "s1", turnId: "turn-1", reason: "cancelled" })!;
    const endUnknown = normalizeStreamEnd({ sessionId: "s1", turnId: "turn-1", reason: "weird" })!;
    const tail: StreamingTail = {
      turnId: "turn-1",
      step: 0,
      text: "Hi",
      toolCalls: [],
      baselineMessageCount: 0,
      completed: false,
    };
    const completed = applyStreamEnd(tail, endCompleted);
    expect(completed).not.toBeNull();
    expect(completed?.text).toBe("Hi");
    expect(completed?.completed).toBe(true);
    expect(applyStreamEnd(tail, endCancelled)).toBeNull();
    expect(applyStreamEnd(tail, endUnknown)).toBeNull();
    expect(applyStreamEnd(tail, { ...endCompleted, turnId: "other" })).toBe(tail);
    expect(applyStreamDelta(completed!, { sessionId: "s1", turnId: "turn-1", step: 0, textDelta: "!" }, 0).completed).toBe(false);
  });

  it("ignores malformed stream events", () => {
    expect(normalizeStreamDelta(null)).toBeNull();
    expect(normalizeStreamDelta({ sessionId: "s1" })).toBeNull();
    expect(normalizeStreamDelta({ sessionId: "s1", turnId: "t", step: 0 })).toBeNull();
    expect(normalizeStreamEnd({ sessionId: "s1" })).toBeNull();
  });
});

describe("projection normalization + row mapping", () => {
  it("normalizes Rust projection JSON and snapshots", () => {
    const rawState = {
      session_id: "s1",
      status: "idle",
      messages: [
        { id: "m:0", role: "user", content: "hi", tool_calls: [], tool_call_id: null },
        {
          id: "m:1",
          role: "assistant",
          content: "",
          tool_calls: [{ call_id: "c1", name: "shell_exec", args: { argv: ["ls"] } }],
          tool_call_id: null,
        },
      ],
      inbox: [],
      last_seq: 5,
    };
    const state = normalizeProjectionState(rawState);
    expect(state?.sessionId).toBe("s1");
    expect(state?.messages[1]?.toolCalls[0]?.callId).toBe("c1");
    const snapshot = normalizeProjectionSnapshot({ gen: 2, rev: 4, state: rawState });
    expect(snapshot).toEqual({ gen: 2, rev: 4, state });
    expect(normalizeProjectionSnapshot({ gen: 2, rev: 4, state: { status: "idle" } })).toBeNull();
    expect(normalizeProjectionState({ session_id: "s", status: "bogus", messages: [] })).toBeNull();
  });

  it("maps user + assistant + tool results into deterministic rows", () => {
    const state: ProjectionState = {
      sessionId: "s1",
      status: "idle",
      lastSeq: 7,
      messages: [
        user(0, "你好"),
        assistant(1, "运行命令", [
          { callId: "call-1", name: "shell_exec", args: { argv: ["ls"], cwd: "C:/demo" } },
        ]),
        tool(2, "call-1", "a.txt\nb.txt"),
      ],
    };
    const rows = mapProjectionToRows(state, {
      timestampBase: 1_000,
      userCommandIds: new Map([["m:0", "cmd-1"]]),
    });
    expect(rows.map((row) => [row.rowId, row.kind, row.turnId])).toEqual([
      [1, "turnHeader", "turn-1"],
      [2, "userInput", "turn-1"],
      [3, "assistantText", "turn-1"],
      [4, "toolCall", "turn-1"],
    ]);
    expect(rows[0]).toMatchObject({
      rowId: 1,
      kind: "turnHeader",
      origin: "userInput",
      state: "completedSuccess",
      sourceCommandId: "cmd-1",
      createdAt: 1_000,
      createdAtSeq: 1,
    });
    expect(rows[1]).toMatchObject({
      kind: "userInput",
      origin: "realUser",
      text: "你好",
      attachments: [],
      inputOrigin: "desktop",
      sourceCommandId: "cmd-1",
    });
    expect(rows[2]).toMatchObject({ kind: "assistantText", text: "运行命令", state: "complete" });
    expect(rows[3]).toMatchObject({
      kind: "toolCall",
      toolCallId: "call-1",
      toolName: "shell_exec",
      status: "success",
      inputText: JSON.stringify({ argv: ["ls"], cwd: "C:/demo" }),
      input: { argv: ["ls"], cwd: "C:/demo" },
      output: { text: "a.txt\nb.txt" },
    });
  });

  it("treats derive's missing-result marker as not success and matches pending approvals", () => {
    const raw = normalizeApprovalRequest(approvalRaw)!;
    const record = buildPendingApprovalRecord(raw, 55);
    const pendingState: ProjectionState = {
      sessionId: "session-1",
      status: "running",
      lastSeq: 4,
      messages: [
        user(0, "run"),
        assistant(1, "", [{ callId: "call-9", name: "shell_exec", args: { argv: ["ls"] } }]),
      ],
    };
    const pendingRows = mapProjectionToRows(pendingState, {
      timestampBase: 10,
      pendingApprovals: [record],
    });
    const pendingTool = pendingRows.find((row) => row.kind === "toolCall");
    expect(pendingTool).toMatchObject({
      kind: "toolCall",
      status: "pendingApproval",
      approvalInteractionId: "corr-1",
      turnId: "turn-1",
    });
    expect(pendingRows.find((row) => row.kind === "turnHeader")).toMatchObject({
      state: "running",
    });

    const missingMarkerState: ProjectionState = {
      sessionId: "session-1",
      status: "running",
      lastSeq: 5,
      messages: [
        user(0, "run"),
        assistant(1, "", [{ callId: "call-9", name: "shell_exec", args: {} }]),
        tool(2, "call-9", MISSING_TOOL_RESULT_BODY),
      ],
    };
    const missingRows = mapProjectionToRows(missingMarkerState, { timestampBase: 10 });
    const missingTool = missingRows.find((row) => row.kind === "toolCall");
    expect(missingTool).toMatchObject({ kind: "toolCall", status: "running" });
    expect(missingTool && "output" in missingTool ? missingTool.output : undefined).toBeUndefined();

    const idleMissingState: ProjectionState = {
      ...missingMarkerState,
      status: "idle",
    };
    const idleMissingRows = mapProjectionToRows(idleMissingState, { timestampBase: 10 });
    expect(idleMissingRows.find((row) => row.kind === "toolCall")).toMatchObject({
      status: "cancelled",
    });
  });

  it("creates an implicit turn for leading assistant/tool messages and new turns per user", () => {
    const state: ProjectionState = {
      sessionId: "s1",
      status: "running",
      lastSeq: 6,
      messages: [
        assistant(0, "leading"),
        user(1, "next"),
        assistant(2, "reply"),
      ],
    };
    const rows = mapProjectionToRows(state, { timestampBase: 100 });
    expect(rows.filter((row) => row.kind === "turnHeader").map((row) => row.turnId)).toEqual([
      "turn-1",
      "turn-2",
    ]);
    expect(rows.map((row) => row.kind)).toEqual([
      "turnHeader",
      "assistantText",
      "turnHeader",
      "userInput",
      "assistantText",
    ]);
    const headers = rows.filter((row) => row.kind === "turnHeader");
    expect(headers[0]?.state).toBe("completedSuccess");
    expect(headers[1]?.state).toBe("running");
  });

  it("builds high-rowId streaming tail rows", () => {
    const rows = buildStreamingTailRows(
      {
        turnId: "turn-1",
        step: 2,
        text: "Hel",
        toolCalls: [{ index: 0, name: "shell_exec", args: '{"a"' }],
        baselineMessageCount: 1,
        completed: false,
      },
      500,
    );
    expect(rows).toHaveLength(2);
    expect(rows[0]).toMatchObject({
      rowId: 1_000_002,
      kind: "assistantText",
      state: "streaming",
      text: "Hel",
      turnId: "turn-1",
      createdAt: 500,
    });
    expect(rows[1]).toMatchObject({
      rowId: 2_000_000 + 2 * 1000,
      kind: "toolCall",
      status: "inputStreaming",
      toolName: "shell_exec",
      inputText: '{"a"',
    });
  });
});

describe("conversation snapshot + wire frames", () => {
  const state: ProjectionState = {
    sessionId: "0b0f0d2e-8d1e-4a5e-9a2b-5b9c1f9f0001",
    status: "idle",
    lastSeq: 3,
    messages: [
      user(0, "第一句话"),
      assistant(1, "你好！"),
    ],
  };

  it("builds a schema-valid full snapshot with all required fields", () => {
    const snapshot = buildConversationSnapshot({
      sessionId: state.sessionId,
      state,
      seq: 1,
      revision: 1,
      now: 1_700_000_000_000,
      timestampBase: 1_700_000_000_000,
      provider: "p1",
      model: "m1",
    });
    const parsed = conversationSnapshotSchema.parse(snapshot);
    expect(parsed.protocolVersion).toBe(1);
    expect(parsed.sessionId).toBe(state.sessionId);
    expect(parsed.logEpoch).toBe("witcode-1");
    expect(parsed.seq).toBe(1);
    expect(parsed.control).toMatchObject({
      phase: "completedSuccess",
      sessionEnded: false,
      canStop: false,
      stopState: "idle",
      stopTargetKind: "unknown",
      activeWorks: [],
      lastError: null,
      apiRetry: null,
    });
    expect(parsed.availability).toMatchObject({
      fork: expect.objectContaining({ allowed: expect.any(Boolean) }),
      compact: expect.objectContaining({ allowed: expect.any(Boolean) }),
      switchModelConfig: expect.objectContaining({ allowed: expect.any(Boolean) }),
      setFollowupMode: { allowed: true },
      queueEdit: expect.objectContaining({ allowed: expect.any(Boolean) }),
      sendQueuedNow: expect.objectContaining({ allowed: expect.any(Boolean) }),
      pauseGoal: expect.objectContaining({ allowed: expect.any(Boolean) }),
      resumeGoal: expect.objectContaining({ allowed: expect.any(Boolean) }),
    });
    expect(parsed.inputRouting.mode).toBe("startNow");
    expect(parsed.meta).toEqual({ title: "第一句话", titleSource: "default" });
    expect(parsed.config).toMatchObject({
      provider: "p1",
      model: "m1",
      thought: "disabled",
      thoughtLevels: [],
      modelSelection: {
        providerId: "p1",
        modelId: "m1",
        options: { reasoningLevel: "disabled" },
      },
      followupMode: "queue",
      mode: "build",
    });
    expect(parsed.usage).toEqual({
      contextWindow: null,
      cumulative: { inputTokens: 0, outputTokens: 0, cacheReadTokens: 0, cacheWriteTokens: 0 },
    });
    expect(parsed.queue).toEqual({ items: [], autoDrain: true });
    expect(parsed.pendingCommands).toEqual([]);
    expect(parsed.backgroundWorks).toEqual([]);
    expect(parsed.subagents).toEqual({
      revision: 0,
      childSessionIds: [],
      running: [],
      endedTotal: 0,
    });
    expect(parsed.goal).toBeNull();
    expect(parsed.plan).toBeNull();
    expect(parsed.workspaceHookAdmission).toBeNull();
    expect(parsed.modelTransition).toBeNull();
    expect(parsed.rows.window.map((row) => row.kind)).toEqual([
      "turnHeader",
      "userInput",
      "assistantText",
    ]);
    expect(parsed.rows.totalCount).toBe(3);
    expect(parsed.rows.firstRowId).toBe(1);
  });

  it("projects historical session modelSelection with a non-empty reasoningLevel and omits it without provider/model", () => {
    const historical = buildConversationSnapshot({
      sessionId: state.sessionId,
      state,
      seq: 3,
      revision: 2,
      now: 1_700_000_000_000,
      provider: "provider-a",
      model: "model-a",
    });
    const parsedHistorical = conversationSnapshotSchema.parse(historical);
    expect(parsedHistorical.config.thought).toBe("disabled");
    expect(parsedHistorical.config.modelSelection).toEqual({
      providerId: "provider-a",
      modelId: "model-a",
      options: { reasoningLevel: "disabled" },
    });
    expect(parsedHistorical.config.modelSelection?.options?.reasoningLevel?.length).toBeGreaterThan(0);

    const explicitThought = buildConversationSnapshot({
      sessionId: state.sessionId,
      state,
      seq: 3,
      revision: 2,
      provider: "provider-a",
      model: "model-a",
      thought: "high",
    });
    expect(conversationSnapshotSchema.parse(explicitThought).config).toMatchObject({
      provider: "provider-a",
      model: "model-a",
      thought: "high",
      modelSelection: {
        providerId: "provider-a",
        modelId: "model-a",
        options: { reasoningLevel: "high" },
      },
    });

    const noProvider = buildConversationSnapshot({
      sessionId: state.sessionId,
      state,
      seq: 3,
      revision: 2,
      provider: "",
      model: "model-a",
    });
    expect(conversationSnapshotSchema.parse(noProvider).config.modelSelection).toBeUndefined();
    expect(conversationSnapshotSchema.parse(noProvider).config.thought).toBe("disabled");

    const noModel = buildConversationSnapshot({
      sessionId: state.sessionId,
      state,
      seq: 3,
      revision: 2,
      provider: "provider-a",
      model: "   ",
    });
    expect(conversationSnapshotSchema.parse(noModel).config.modelSelection).toBeUndefined();
  });

  it("includes pending permission interactions and streaming rows in the snapshot", () => {
    const raw = normalizeApprovalRequest(approvalRaw)!;
    const record = buildPendingApprovalRecord(raw, 100);
    const runningState: ProjectionState = {
      sessionId: state.sessionId,
      status: "running",
      lastSeq: 4,
      messages: [
        user(0, "run"),
        assistant(1, "", [{ callId: "call-1", name: "shell_exec", args: { argv: ["ls"] } }]),
      ],
    };
    const snapshot = buildConversationSnapshot({
      sessionId: runningState.sessionId,
      state: runningState,
      seq: 4,
      revision: 3,
      now: 2_000,
      timestampBase: 1_000,
      pendingApprovals: [record],
      tail: {
        turnId: "turn-1",
        step: 0,
        text: "partial",
        toolCalls: [],
        baselineMessageCount: 1,
        completed: true,
      },
      titleOverride: "自定义标题",
    });
    const parsed = conversationSnapshotSchema.parse(snapshot);
    expect(parsed.meta).toEqual({ title: "自定义标题", titleSource: "custom" });
    expect(parsed.control.phase).toBe("running");
    expect(parsed.control.canStop).toBe(true);
    expect(parsed.pendingInteractions).toHaveLength(1);
    expect(parsed.pendingInteractions[0]?.interactionId).toBe("corr-1");
    expect(parsed.rows.window.at(-1)).toMatchObject({
      kind: "assistantText",
      state: "streaming",
      text: "partial",
      rowId: 1_000_000,
    });
    const toolRow = parsed.rows.window.find((row) => row.kind === "toolCall");
    expect(toolRow).toMatchObject({ status: "pendingApproval", approvalInteractionId: "corr-1" });
    const header = parsed.rows.window.find((row) => row.kind === "turnHeader");
    expect(header).toMatchObject({ state: "running" });
  });

  it("builds schema-valid conversation wire frames", () => {
    const snapshot = buildConversationSnapshot({
      sessionId: state.sessionId,
      state,
      seq: 1,
      revision: 1,
      now: 1_000,
      timestampBase: 1_000,
    });
    const wire = buildConversationWireFrame({
      sessionId: state.sessionId,
      subscriptionId: "sub-1",
      deliveryKind: "initial",
      ordinal: 1,
      snapshot,
      sentAt: 1_000,
    });
    const logical = conversationTopicFrameSchema.parse(wire.frame);
    const parsedWire = conversationTopicWireFrameSchema.parse(wire) as ConversationTopicWireFrame;
    expect(parsedWire.kind).toBe("complete");
    if (parsedWire.kind !== "complete") return;
    expect(parsedWire.deliveryKind).toBe("initial");
    expect(parsedWire.logicalFrameOrdinal).toBe(1);
    expect(parsedWire.topic).toBe(`conversation/${state.sessionId}`);
    expect(parsedWire.subscriptionId).toBe("sub-1");
    const frame = parsedWire.frame as ConversationTopicFrame;
    expect(frame.topic).toBe(`conversation/${state.sessionId}`);
    expect(frame.subscriptionId).toBe("sub-1");
    expect(frame.fromSeq).toBe(0);
    expect(frame.toSeq).toBe(1);
    expect(frame.payload.kind).toBe("snapshot");
    expect(logical.fromSeq).toBe(0);
    if (frame.payload.kind !== "snapshot") return;
    expect(frame.payload.snapshot.seq).toBe(1);
  });
});

describe("sessions-index snapshot + wire frames", () => {
  it("maps session_list entries, filters workspace and applies local overrides", () => {
    const raw = normalizeApprovalRequest(approvalRaw)!;
    const record = buildPendingApprovalRecord(raw, 123);
    const snapshot = buildSessionsIndexSnapshot({
      workspaceId: "C:/dev/demo",
      workspacePath: "C:/dev/demo",
      entries: [
        {
          id: "s-running",
          title: "运行中",
          workspace: "C:/dev/demo",
          createdAt: "2026-12-16T00:00:00.000Z",
          updatedAt: "2026-12-16T00:01:00.000Z",
          status: "active",
          lastSeq: 5,
          running: true,
        },
        {
          id: "s-closed",
          title: "已关闭",
          workspace: "C:\\dev\\demo",
          createdAt: "2026-12-15T00:00:00.000Z",
          updatedAt: "2026-12-15T00:01:00.000Z",
          status: "closed",
          lastSeq: 2,
          running: false,
        },
        {
          id: "s-other",
          title: "其他项目",
          workspace: "C:/dev/other",
          createdAt: "2026-12-15T00:00:00.000Z",
          updatedAt: "2026-12-15T00:01:00.000Z",
          status: "active",
          lastSeq: 1,
          running: false,
        },
      ],
      overrides: new Map([
        [
          "s-running",
          { titleOverride: "我的任务", pendingApprovals: [record] },
        ],
      ]),
      now: 1_700_000_000_000,
    });
    const parsed = sessionsIndexSnapshotSchema.parse(snapshot);
    expect(parsed.protocolVersion).toBe(1);
    expect(parsed.workspaceId).toBe("C:/dev/demo");
    expect(parsed.logEpoch).toBe("witcode-1");
    expect(parsed.sessions.map((entry) => entry.sessionId)).toEqual(["s-running", "s-closed"]);
    const running = parsed.sessions[0]!;
    expect(running).toMatchObject({
      workspaceId: "C:/dev/demo",
      title: "我的任务",
      titleSource: "custom",
      phase: "running",
      sessionEnded: false,
      hasBackgroundWork: false,
      pendingInteraction: {
        interactionId: "corr-1",
        kind: "permission",
        toolName: "shell_exec",
      },
      pendingInteractionSummary: { permissionCount: 1, userInputCount: 0 },
    });
    expect(running.lastActivityAt).toBe(Date.parse("2026-12-16T00:01:00.000Z"));
    expect(running.createdAt).toBe(Date.parse("2026-12-16T00:00:00.000Z"));
    const closed = parsed.sessions[1]!;
    expect(closed).toMatchObject({
      title: "已关闭",
      titleSource: "default",
      phase: "completedSuccess",
      sessionEnded: true,
    });
    expect(closed.pendingInteraction).toBeUndefined();

    const frame = buildSessionsIndexWireFrame({
      workspaceId: "C:/dev/demo",
      subscriptionId: "index-1",
      deliveryKind: "initial",
      ordinal: 1,
      batchSeq: 1,
      snapshot,
      sentAt: 10,
    });
    const parsedWire = sessionsIndexTopicWireFrameSchema.parse(frame) as SessionsIndexTopicWireFrame;
    expect(parsedWire.kind).toBe("complete");
    if (parsedWire.kind !== "complete") return;
    expect(parsedWire.topic).toBe("sessions-index/C:/dev/demo");
    expect(parsedWire.frame.topic).toBe("sessions-index/C:/dev/demo");
    expect(parsedWire.frame.fromSeq).toBe(0);
    expect(parsedWire.frame.toSeq).toBe(1);
  });

  it("parses provider defaults and model selections defensively", () => {
    expect(
      parseProviderDefaults({
        active_provider: "p2",
        providers: [
          { id: "p1", model: "m1" },
          { id: "p2", model: "m2" },
        ],
      }),
    ).toEqual({ provider: "p2", model: "m2", thought: "disabled" });
    expect(
      parseProviderDefaults({
        active_provider: "p2",
        providers: [
          { id: "p1", model: "m1" },
          { id: "p2", model: "m2", thought: "   " },
        ],
      }),
    ).toEqual({ provider: "p2", model: "m2", thought: "disabled" });
    expect(parseProviderDefaults({ active_provider: "missing", providers: [] })).toEqual({
      provider: "",
      model: "",
      thought: "disabled",
    });
    expect(parseProviderDefaults(null)).toEqual({
      provider: "",
      model: "",
      thought: "disabled",
    });
    expect(
      readModelSelection({
        providerId: "p1",
        modelId: "m1",
        options: { reasoningLevel: "high" },
      }),
    ).toEqual({ provider: "p1", model: "m1", thought: "high" });
    expect(readModelSelection({ providerId: "p1", modelId: "m1" })).toEqual({
      provider: "p1",
      model: "m1",
      thought: "disabled",
    });
    expect(readModelSelection({ providerId: "p1" })).toBeNull();
  });
});
