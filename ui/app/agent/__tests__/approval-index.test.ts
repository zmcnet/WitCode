import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IServiceAccessor } from "@zcode/services";
import {
  commandAckSchema,
  pendingInteractionSchema,
  v4ConversationResyncResultSchema,
  v4SessionsIndexSubscribeResultSchema,
  type ConversationTopicWireCandidate,
  type SessionsIndexTopicWireCandidate,
} from "@zcode/shared/zcode-protocol-v4";
import { createWitCodeAgentService } from "../index.js";
import {
  createHarness,
  makeEnvelope,
  parseConversationFrame,
  parseSessionsIndexFrame,
  rawAssistantMessage,
  rawUserMessage,
  type MockHarness,
} from "./harness.js";

const WORKSPACE = "C:/dev/demo";
const SESSION_ID = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const CLOSED_ID = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const OTHER_ID = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";

const services: Array<IServiceAccessor["zcodeAgentService"]> = [];

function setup(): { harness: MockHarness; service: IServiceAccessor["zcodeAgentService"] } {
  const harness = createHarness({ workspacePath: WORKSPACE });
  const service = createWitCodeAgentService({ workspacePath: WORKSPACE, bridge: harness.bridge });
  services.push(service);
  return { harness, service };
}

async function flush(times = 8): Promise<void> {
  for (let index = 0; index < times; index += 1) await Promise.resolve();
}

async function advance(ms = 40): Promise<void> {
  await vi.advanceTimersByTimeAsync(ms);
  await flush();
}

function approvalPayload(
  sessionId: string,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    session_id: sessionId,
    item_id: "corr-1",
    correlation_id: "corr-1",
    agent_id: "main",
    reason: "需要执行命令",
    args_hash: "hash-1",
    kind: "command",
    title: "命令审批",
    risk_level: "high",
    actions: ["approve", "approve_for_session", "deny", "abort"],
    command: { argv: ["ls", "-la"], cwd: WORKSPACE },
    edit: null,
    delete: null,
    mcp: null,
    ...overrides,
  };
}

function conversationFrames(
  frames: ConversationTopicWireCandidate[],
  sessionId: string,
) {
  return frames
    .map(parseConversationFrame)
    .filter((frame) => frame.topic === `conversation/${sessionId}`);
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  for (const service of services.splice(0)) {
    try {
      service.disposeAll();
    } catch {
      // ignore
    }
  }
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("approval interaction lifecycle", () => {
  it("maps approval-requested to pendingInteractions + pendingApproval tool row and resolves it", async () => {
    const { service, harness } = setup();
    const dispatchEvent = vi.fn();
    vi.stubGlobal("window", { dispatchEvent });
    harness.seedSession(SESSION_ID, {
      status: "running",
      messages: [
        rawUserMessage(0, "列目录"),
        rawAssistantMessage(1, "", [
          { callId: "call-1", name: "shell_exec", args: { argv: ["ls", "-la"] } },
        ]),
      ],
    });
    const frames: ConversationTopicWireCandidate[] = [];
    service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_ID });
    await advance(0);
    dispatchEvent.mockClear();

    const initial = conversationFrames(frames, SESSION_ID).at(-1)!;
    expect(
      initial.snapshot.rows.window.find((row) => row.kind === "toolCall"),
    ).toMatchObject({ kind: "toolCall", status: "running" });
    expect(initial.snapshot.pendingInteractions).toEqual([]);

    harness.emit("witcode://approval-requested", approvalPayload(SESSION_ID));
    await advance(40);
    expect(dispatchEvent).toHaveBeenCalled();
    const pendingFrame = conversationFrames(frames, SESSION_ID).at(-1)!;
    expect(pendingFrame.snapshot.pendingInteractions).toHaveLength(1);
    const interaction = pendingInteractionSchema.parse(
      pendingFrame.snapshot.pendingInteractions[0],
    );
    expect(interaction).toMatchObject({
      interactionId: "corr-1",
      kind: "permission",
      anchorRowId: null,
    });
    if (interaction.payload.kind !== "permission") throw new Error("expected permission payload");
    expect(interaction.payload.toolName).toBe("shell_exec");
    expect(interaction.payload.freeText).toBe(true);
    expect(interaction.payload.options.map((option) => option.optionId)).toEqual([
      "approve",
      "approve_for_session",
      "deny",
      "abort",
    ]);
    expect(interaction.payload.summary).toContain("ls -la");
    const toolRow = pendingFrame.snapshot.rows.window.find((row) => row.kind === "toolCall");
    expect(toolRow).toMatchObject({
      kind: "toolCall",
      status: "pendingApproval",
      approvalInteractionId: "corr-1",
    });

    const resolveEnvelope = makeEnvelope(
      "resolveInteraction",
      SESSION_ID,
      {
        interactionId: "corr-1",
        answer: { optionId: "approve_for_session", freeText: null, action: "accept" },
      },
      { commandId: "cmd-resolve-1", clientId: "client-1" },
    );
    const ack = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: resolveEnvelope,
    });
    commandAckSchema.parse(ack);
    expect(ack.status).toBe("accepted");
    expect(ack.result).toEqual({
      type: "resolveInteraction",
      resolvedBy: { clientId: "client-1", optionId: "approve_for_session" },
    });
    expect(harness.approvalAnswers).toEqual([
      {
        correlationId: "corr-1",
        decision: "approve_for_session",
        scope: "session",
      },
    ]);
    await advance(40);
    const resolvedFrame = conversationFrames(frames, SESSION_ID).at(-1)!;
    expect(resolvedFrame.snapshot.pendingInteractions).toEqual([]);
    expect(
      resolvedFrame.snapshot.rows.window.find((row) => row.kind === "toolCall"),
    ).toMatchObject({ status: "running" });
    expect(
      (
        resolvedFrame.snapshot.rows.window.find((row) => row.kind === "toolCall") as
          | Record<string, unknown>
          | undefined
      )?.approvalInteractionId,
    ).toBeUndefined();
  });

  it("rejects unknown options and backend errors while keeping the pending approval", async () => {
    const { service, harness } = setup();
    harness.seedSession(SESSION_ID, {
      status: "running",
      messages: [rawUserMessage(0, "run")],
    });
    const frames: ConversationTopicWireCandidate[] = [];
    service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_ID });
    await advance(0);

    harness.emit(
      "witcode://approval-requested",
      approvalPayload(SESSION_ID, {
        item_id: "corr-2",
        correlation_id: "corr-2",
        title: "写入文件：a.txt",
        kind: "edit",
        command: null,
        edit: { path: "a.txt", diff: "+x" },
        risk_level: "medium",
      }),
    );
    await advance(40);
    expect(
      conversationFrames(frames, SESSION_ID).at(-1)!.snapshot.pendingInteractions[0]
        ?.interactionId,
    ).toBe("corr-2");

    await expect(
      service.sendConversationCommandV4({
        workspacePath: WORKSPACE,
        envelope: makeEnvelope("resolveInteraction", SESSION_ID, {
          interactionId: "corr-2",
          answer: { optionId: "always" },
        }),
      }),
    ).rejects.toThrow("未知的审批选项");
    expect(harness.approvalAnswers).toHaveLength(0);

    harness.setApprovalError("审批已过期或已被处理");
    await expect(
      service.sendConversationCommandV4({
        workspacePath: WORKSPACE,
        envelope: makeEnvelope("resolveInteraction", SESSION_ID, {
          interactionId: "corr-2",
          answer: { optionId: "deny", freeText: "不行" },
        }),
      }),
    ).rejects.toThrow("审批已过期或已被处理");
    expect(harness.approvalAnswers).toHaveLength(0);
    await advance(40);
    expect(
      conversationFrames(frames, SESSION_ID).at(-1)!.snapshot.pendingInteractions,
    ).toHaveLength(1);

    harness.setApprovalError(null);
    const denyAck = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: makeEnvelope(
        "resolveInteraction",
        SESSION_ID,
        {
          interactionId: "corr-2",
          answer: { optionId: "deny", freeText: "不行" },
        },
        { commandId: "cmd-deny", clientId: "client-2" },
      ),
    });
    commandAckSchema.parse(denyAck);
    expect(denyAck.status).toBe("accepted");
    expect(denyAck.result).toEqual({
      type: "resolveInteraction",
      resolvedBy: { clientId: "client-2", optionId: "deny" },
    });
    expect(harness.approvalAnswers).toEqual([
      { correlationId: "corr-2", decision: "deny", reason: "不行" },
    ]);
    await advance(40);
    expect(
      conversationFrames(frames, SESSION_ID).at(-1)!.snapshot.pendingInteractions,
    ).toEqual([]);
  });

  it("clears pending approvals on stop and sends cancel_run", async () => {
    const { service, harness } = setup();
    harness.seedSession(SESSION_ID, {
      status: "running",
      messages: [rawUserMessage(0, "run")],
    });
    const frames: ConversationTopicWireCandidate[] = [];
    service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_ID });
    await advance(0);
    harness.emit(
      "witcode://approval-requested",
      approvalPayload(SESSION_ID, { item_id: "corr-3", correlation_id: "corr-3" }),
    );
    await advance(40);
    expect(
      conversationFrames(frames, SESSION_ID).at(-1)!.snapshot.pendingInteractions,
    ).toHaveLength(1);

    const stopAck = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: makeEnvelope("stop", SESSION_ID, { expectedForegroundExecutionId: "exec-1" }),
    });
    commandAckSchema.parse(stopAck);
    expect(stopAck.status).toBe("accepted");
    expect(harness.lastInvocation("submit_intent")?.args).toMatchObject({
      sessionId: SESSION_ID,
      intent: { type: "cancel_run" },
    });
    await advance(40);
    expect(
      conversationFrames(frames, SESSION_ID).at(-1)!.snapshot.pendingInteractions,
    ).toEqual([]);
  });
});

describe("sessions-index subscription", () => {
  function seedSessionList(harness: MockHarness): void {
    harness.setSessionList([
      {
        id: SESSION_ID,
        title: "运行中的任务",
        workspace: WORKSPACE,
        createdAt: "2026-12-16T00:00:00.000Z",
        updatedAt: "2026-12-16T00:05:00.000Z",
        status: "active",
        lastSeq: 5,
        running: true,
      },
      {
        id: CLOSED_ID,
        title: "旧任务",
        workspace: WORKSPACE,
        createdAt: "2026-12-15T00:00:00.000Z",
        updatedAt: "2026-12-15T00:05:00.000Z",
        status: "closed",
        lastSeq: 2,
        running: false,
      },
      {
        id: OTHER_ID,
        title: "别处",
        workspace: "C:/dev/other",
        createdAt: "2026-12-14T00:00:00.000Z",
        updatedAt: "2026-12-14T00:05:00.000Z",
        status: "active",
        lastSeq: 1,
        running: false,
      },
    ]);
  }

  it("emits schema-valid index snapshots and refreshes on renames and approvals", async () => {
    const { service, harness } = setup();
    seedSessionList(harness);
    const dispatchEvent = vi.fn();
    vi.stubGlobal("window", { dispatchEvent });
    const frames: SessionsIndexTopicWireCandidate[] = [];
    const listener = service.onDynamicSessionsIndexFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    expect(typeof listener.dispose).toBe("function");

    const subscribeResult = await service.subscribeSessionsIndexV4({
      workspacePath: WORKSPACE,
      runtimePolicy: "existing-only",
    });
    v4SessionsIndexSubscribeResultSchema.parse(subscribeResult);
    expect(subscribeResult.ack).toMatchObject({
      mode: "snapshot",
      logEpoch: "witcode-1",
    });
    expect(frames).toHaveLength(0);
    expect(harness.invocationCount("session_list")).toBe(1);
    await advance(0);
    expect(frames).toHaveLength(1);
    const initial = parseSessionsIndexFrame(frames[0]!);
    expect(initial.deliveryKind).toBe("initial");
    expect(initial.ordinal).toBe(1);
    expect(initial.toSeq).toBe(1);
    expect(initial.topic).toBe(`sessions-index/${WORKSPACE}`);
    expect(initial.subscriptionId).toBe(subscribeResult.ack.subscriptionId);
    expect(initial.snapshot).toMatchObject({
      protocolVersion: 1,
      workspaceId: WORKSPACE,
      logEpoch: "witcode-1",
    });
    expect(initial.snapshot.sessions.map((session) => session.sessionId)).toEqual([
      SESSION_ID,
      CLOSED_ID,
    ]);
    const runningSummary = initial.snapshot.sessions[0]!;
    expect(runningSummary).toMatchObject({
      workspaceId: WORKSPACE,
      title: "运行中的任务",
      titleSource: "default",
      phase: "running",
      sessionEnded: false,
      hasBackgroundWork: false,
    });
    expect(runningSummary.lastActivityAt).toBe(Date.parse("2026-12-16T00:05:00.000Z"));
    expect(runningSummary.createdAt).toBe(Date.parse("2026-12-16T00:00:00.000Z"));
    expect(initial.snapshot.sessions[1]).toMatchObject({
      title: "旧任务",
      phase: "completedSuccess",
      sessionEnded: true,
    });

    // renameSession updates the local title override and refreshes the index.
    const renameAck = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: makeEnvelope("renameSession", SESSION_ID, { title: "重命名任务" }),
    });
    expect(renameAck.status).toBe("accepted");
    expect(dispatchEvent).toHaveBeenCalled();
    await advance(120);
    expect(frames).toHaveLength(2);
    const renamedFrame = parseSessionsIndexFrame(frames[1]!);
    expect(renamedFrame.deliveryKind).toBe("online");
    expect(renamedFrame.ordinal).toBe(2);
    expect(renamedFrame.toSeq).toBe(2);
    expect(renamedFrame.snapshot.sessions[0]).toMatchObject({
      title: "重命名任务",
      titleSource: "custom",
    });

    // Approval events surface pendingInteraction + summary on the index row.
    harness.emit("witcode://approval-requested", approvalPayload(SESSION_ID));
    await advance(120);
    expect(frames).toHaveLength(3);
    const approvalFrame = parseSessionsIndexFrame(frames[2]!);
    expect(approvalFrame.deliveryKind).toBe("online");
    expect(approvalFrame.ordinal).toBe(3);
    expect(approvalFrame.snapshot.sessions[0]).toMatchObject({
      pendingInteraction: {
        interactionId: "corr-1",
        kind: "permission",
        toolName: "shell_exec",
      },
      pendingInteractionSummary: { permissionCount: 1, userInputCount: 0 },
    });

    const resolveAck = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: makeEnvelope("resolveInteraction", SESSION_ID, {
        interactionId: "corr-1",
        answer: { optionId: "approve" },
      }),
    });
    expect(resolveAck.status).toBe("accepted");
    await advance(120);
    expect(frames).toHaveLength(4);
    const resolvedFrame = parseSessionsIndexFrame(frames[3]!);
    expect(resolvedFrame.ordinal).toBe(4);
    expect(resolvedFrame.snapshot.sessions[0]?.pendingInteraction).toBeUndefined();
    expect(resolvedFrame.snapshot.sessions[0]?.pendingInteractionSummary).toBeUndefined();
    expect(harness.approvalAnswers[0]).toEqual({
      correlationId: "corr-1",
      decision: "approve",
    });

    // resync refreshes session_list and sends a recovery snapshot frame.
    const listCallsBeforeResync = harness.invocationCount("session_list");
    const resyncResult = await service.resyncSessionsIndexV4({
      workspacePath: WORKSPACE,
      subscriptionId: subscribeResult.ack.subscriptionId,
      base: { logEpoch: "witcode-1", seq: 4 },
      runtimePolicy: "existing-only",
    });
    v4ConversationResyncResultSchema.parse(resyncResult);
    expect(harness.invocationCount("session_list")).toBe(listCallsBeforeResync + 1);
    await advance(40);
    expect(frames).toHaveLength(5);
    const recoveryFrame = parseSessionsIndexFrame(frames[4]!);
    expect(recoveryFrame.deliveryKind).toBe("recovery");
    expect(recoveryFrame.ordinal).toBe(5);
    expect(recoveryFrame.toSeq).toBe(5);
    expect(recoveryFrame.subscriptionId).toBe(subscribeResult.ack.subscriptionId);

    // Unsubscribe stops further frames even if more changes happen.
    await service.unsubscribeSessionsIndexV4({
      workspacePath: WORKSPACE,
      subscriptionId: subscribeResult.ack.subscriptionId,
    });
    harness.emit(
      "witcode://approval-requested",
      approvalPayload(SESSION_ID, { item_id: "corr-4", correlation_id: "corr-4" }),
    );
    await advance(120);
    expect(frames).toHaveLength(5);

    await expect(
      service.resyncSessionsIndexV4({
        workspacePath: WORKSPACE,
        subscriptionId: subscribeResult.ack.subscriptionId,
        base: null,
      }),
    ).rejects.toThrow("恢复会话列表订阅失败");
    listener.dispose();
  });

  it("uses workspaceIdentity as workspaceId and supports queued frames + list failures", async () => {
    const { service, harness } = setup();
    seedSessionList(harness);
    const identity = "identity-workspace-1";
    const frames: SessionsIndexTopicWireCandidate[] = [];
    const subscribeResult = await service.subscribeSessionsIndexV4({
      workspacePath: WORKSPACE,
      workspaceIdentity: identity,
      runtimePolicy: "existing-only",
    });
    await advance(40);
    expect(frames).toHaveLength(0);
    service.onDynamicSessionsIndexFrame({
      workspacePath: WORKSPACE,
      workspaceIdentity: identity,
    })((frame) => frames.push(frame));
    expect(frames).toHaveLength(1);
    const parsed = parseSessionsIndexFrame(frames[0]!);
    expect(parsed.topic).toBe(`sessions-index/${identity}`);
    expect(parsed.snapshot.workspaceId).toBe(identity);
    expect(parsed.snapshot.sessions.map((session) => session.sessionId)).toEqual([
      SESSION_ID,
      CLOSED_ID,
    ]);

    await service.unsubscribeSessionsIndexV4({
      workspacePath: WORKSPACE,
      subscriptionId: subscribeResult.ack.subscriptionId,
    });
    harness.setSessionListError("会话列表暂时不可用");
    await expect(
      service.subscribeSessionsIndexV4({
        workspacePath: WORKSPACE,
        workspaceIdentity: identity,
      }),
    ).rejects.toThrow("会话列表暂时不可用");
    harness.setSessionListError(null);

    const retry = await service.subscribeSessionsIndexV4({
      workspacePath: WORKSPACE,
      workspaceIdentity: identity,
    });
    expect(retry.ack.subscriptionId).not.toBe(subscribeResult.ack.subscriptionId);
    await expect(
      service.resyncSessionsIndexV4({
        workspacePath: WORKSPACE,
        workspaceIdentity: identity,
        subscriptionId: "missing-sub",
        base: null,
      }),
    ).rejects.toThrow("恢复会话列表订阅失败");
  });
});
