import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IServiceAccessor } from "@zcode/services";
import {
  clientHelloSchema,
  commandAckSchema,
  commandsQueryResultSchema,
  helloMessageSchema,
  v4ConversationPlansResultSchema,
  v4ConversationResyncResultSchema,
  v4ConversationRowsRangeResultSchema,
  v4ConversationSubscribeResultSchema,
  type CommandEnvelope,
  type ConversationTopicWireCandidate,
} from "@zcode/shared/zcode-protocol-v4";
import { createWitCodeAgentService } from "../index.js";
import {
  createHarness,
  makeEnvelope,
  parseConversationFrame,
  rawUserMessage,
  type MockHarness,
} from "./harness.js";

const WORKSPACE = "C:/dev/demo";
const SESSION_A = "11111111-1111-4111-8111-111111111111";
const SESSION_B = "22222222-2222-4222-8222-222222222222";

const services: Array<IServiceAccessor["zcodeAgentService"]> = [];

function setup(workspacePath = WORKSPACE): {
  harness: MockHarness;
  service: IServiceAccessor["zcodeAgentService"];
} {
  const harness = createHarness({ workspacePath });
  const service = createWitCodeAgentService({ workspacePath, bridge: harness.bridge });
  services.push(service);
  return { harness, service };
}

async function flush(times = 8): Promise<void> {
  for (let index = 0; index < times; index += 1) {
    await Promise.resolve();
  }
}

async function advance(ms = 40): Promise<void> {
  await vi.advanceTimersByTimeAsync(ms);
  await flush();
}

function framesFor(
  frames: ConversationTopicWireCandidate[],
  sessionId: string,
): ReturnType<typeof parseConversationFrame>[] {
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

describe("handshake and connection events", () => {
  it("publishes a stable hello and validates clientHello", async () => {
    const { service, harness } = setup();
    const hello = helloMessageSchema.parse(await service.helloConversationV4());
    expect(hello.protocolVersion).toBe(3);
    expect(hello.clientMode).toBe("desktop-continuous");
    expect(hello.deliveryProfile).toBe("continuous");
    expect(hello.capabilities.independentPlanState).toBe(true);
    expect(hello.capabilities.nativeDialogs).toBe(false);
    expect(hello.capabilities.binaryFrames).toBe(false);
    expect(hello.capabilities.compression).toBe("none");
    expect(hello.auth).toEqual({});

    const secondHello = await service.helloConversationV4();
    expect(secondHello.connectionId).toBe(hello.connectionId);

    const clientHello = clientHelloSchema.parse({
      kind: "clientHello",
      protocolVersion: 3,
      clientId: "client-1",
      clientKind: "desktop",
      appVersion: "test",
      capabilities: { workspaceHookReviewUi: true },
    });
    await expect(service.initializeConversationV4(clientHello)).resolves.toBeUndefined();
    const invalidClientHello = {
      ...clientHello,
      protocolVersion: 1,
    } as unknown as typeof clientHello;
    await expect(
      service.initializeConversationV4(invalidClientHello),
    ).rejects.toThrow("握手失败");

    await expect(
      service.getSessionLifecycle({ workspacePath: WORKSPACE, sessionId: SESSION_A }),
    ).resolves.toBeNull();
    const lifecycleEvent = service.onDynamicSessionLifecycle({ workspacePath: WORKSPACE });
    expect(typeof lifecycleEvent).toBe("function");
    lifecycleEvent(() => {}).dispose();
    service.onAgentRuntimeRestarted(() => {}).dispose();
    service.onAgentRuntimeLifecycle?.(() => {})?.dispose();
    const localTtft = service.onDynamicLocalTtftFacts?.({ workspacePath: WORKSPACE });
    expect(typeof localTtft).toBe("function");
    localTtft?.(() => {}).dispose();

    expect(await service.initialize({ workspacePath: WORKSPACE })).toMatchObject({
      available: true,
      workspaceKey: WORKSPACE,
    });
    expect(await service.supportsConversationQuoteComment?.({ workspacePath: WORKSPACE })).toBe(false);
    expect(harness.invocations).toHaveLength(0);
  });

  it("falls back safely for unimplemented legacy service methods", async () => {
    const { service } = setup();
    await expect(
      service.syncAppRuntimePreferences({ askUserQuestionAutoResolutionEnabled: false }),
    ).resolves.toBeUndefined();
    const legacy = service as unknown as {
      listSessions: (params: { workspacePath: string }) => Promise<unknown>;
      onDynamicCuaPermissionObservation: () => (
        listener: (event: unknown) => void,
      ) => { dispose(): void };
    };
    await expect(legacy.listSessions({ workspacePath: WORKSPACE })).rejects.toThrow("暂不支持");
    const event = legacy.onDynamicCuaPermissionObservation();
    expect(typeof event).toBe("function");
    const disposable = event(() => {});
    expect(typeof disposable.dispose).toBe("function");
    disposable.dispose();
  });
});

describe("conversation subscription", () => {
  it("ACKs first and emits a schema-valid initial snapshot frame after subscribe", async () => {
    const { service, harness } = setup();
    const frames: ConversationTopicWireCandidate[] = [];
    const subscription = service.onDynamicConversationFrame({ workspacePath: WORKSPACE })(
      (frame) => frames.push(frame),
    );

    const ackResult = await service.subscribeConversationV4({
      workspacePath: WORKSPACE,
      sessionId: SESSION_A,
    });
    v4ConversationSubscribeResultSchema.parse(ackResult);
    expect(ackResult.ack.mode).toBe("snapshot");
    expect(ackResult.ack.logEpoch).toBe("witcode-1");
    expect(ackResult.ack.subscriptionId.length).toBeGreaterThan(0);
    // ACK-only: the initial frame is delivered asynchronously, never in the response.
    expect(frames).toHaveLength(0);
    expect(harness.invocationCount("projection_open")).toBe(1);
    expect(harness.invocationCount("projection_subscribe")).toBe(1);
    expect(harness.listenerCount("witcode://stream-delta")).toBe(1);
    expect(harness.listenerCount("witcode://stream-end")).toBe(1);
    expect(harness.listenerCount("witcode://approval-requested")).toBe(1);

    await advance(0);
    expect(frames).toHaveLength(1);
    const rawWire = frames[0] as unknown as Record<string, unknown>;
    expect(rawWire.wireVersion).toBe(3);
    expect(rawWire.kind).toBe("complete");
    const first = parseConversationFrame(frames[0]!);
    expect(first.deliveryKind).toBe("initial");
    expect(first.ordinal).toBe(1);
    expect(first.subscriptionId).toBe(ackResult.ack.subscriptionId);
    expect(first.topic).toBe(`conversation/${SESSION_A}`);
    expect(first.toSeq).toBe(1);
    expect(first.snapshot).toMatchObject({
      protocolVersion: 1,
      sessionId: SESSION_A,
      logEpoch: "witcode-1",
      seq: 1,
      revision: 1,
    });
    expect(first.snapshot.meta).toEqual({ title: "新会话", titleSource: "default" });
    expect(first.snapshot.config).toMatchObject({
      provider: "p1",
      model: "m1",
      followupMode: "queue",
      mode: "build",
    });
    expect(first.snapshot.control.phase).toBe("draft");
    expect(first.snapshot.rows).toEqual({ window: [], totalCount: 0, firstRowId: null });
    subscription.dispose();
  });

  it("buffers frames until a workspace listener attaches and isolates concurrent sessions", async () => {
    const { service, harness } = setup();

    const ackA = await service.subscribeConversationV4({
      workspacePath: WORKSPACE,
      sessionId: SESSION_A,
    });
    await advance(0); // no listener yet -> frame queued
    const frames: ConversationTopicWireCandidate[] = [];
    const sub = service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    expect(frames).toHaveLength(1);
    expect(parseConversationFrame(frames[0]!)).toMatchObject({
      deliveryKind: "initial",
      subscriptionId: ackA.ack.subscriptionId,
    });

    const ackB = await service.subscribeConversationV4({
      workspacePath: WORKSPACE,
      sessionId: SESSION_B,
    });
    expect(ackB.ack.subscriptionId).not.toBe(ackA.ack.subscriptionId);
    await advance(0);
    expect(frames).toHaveLength(2);
    expect(parseConversationFrame(frames[1]!)).toMatchObject({
      deliveryKind: "initial",
      ordinal: 1,
      subscriptionId: ackB.ack.subscriptionId,
      topic: `conversation/${SESSION_B}`,
    });
    expect(parseConversationFrame(frames[0]!).ordinal).toBe(1);

    // Unsubscribing A must not disturb B or emit further A frames.
    await service.unsubscribeConversationV4({
      workspacePath: WORKSPACE,
      subscriptionId: ackA.ack.subscriptionId,
    });
    harness.emit("witcode://stream-delta", {
      sessionId: SESSION_A,
      turnId: "turn-1",
      step: 0,
      textDelta: "ignored",
    });
    harness.emit("witcode://stream-delta", {
      sessionId: SESSION_B,
      turnId: "turn-1",
      step: 0,
      textDelta: "B-tail",
    });
    await advance(40);
    const aFrames = framesFor(frames, SESSION_A);
    const bFrames = framesFor(frames, SESSION_B);
    expect(aFrames).toHaveLength(1);
    expect(bFrames).toHaveLength(2);
    expect(bFrames[1]!.deliveryKind).toBe("online");
    expect(bFrames[1]!.ordinal).toBe(2);
    expect(bFrames[1]!.snapshot.rows.window.at(-1)).toMatchObject({
      kind: "assistantText",
      state: "streaming",
      text: "B-tail",
    });
    expect(aFrames[0]!.snapshot.rows.window).toHaveLength(0);

    // Resync emits a recovery snapshot and refreshes from projection_snapshot.
    harness.updateSession(SESSION_B, {
      status: "idle",
      messages: [rawUserMessage(0, "恢复内容")],
    });
    const resyncResult = await service.resyncConversationV4({
      workspacePath: WORKSPACE,
      subscriptionId: ackB.ack.subscriptionId,
      base: { logEpoch: "witcode-1", seq: 2 },
    });
    v4ConversationResyncResultSchema.parse(resyncResult);
    expect(resyncResult.ack.subscriptionId).toBe(ackB.ack.subscriptionId);
    await advance(40);
    const latestB = framesFor(frames, SESSION_B).at(-1)!;
    expect(latestB.deliveryKind).toBe("recovery");
    expect(latestB.ordinal).toBe(3);
    expect(latestB.snapshot.rows.window.some((row) => row.kind === "userInput")).toBe(true);
    expect(latestB.toSeq).toBe(latestB.snapshot.seq);
    expect(framesFor(frames, SESSION_A)).toHaveLength(1);

    sub.dispose();
  });

  it("coalesces projection delta refreshes through projection_snapshot", async () => {
    const { service, harness } = setup();
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_A });
    await advance(0);
    const channel = harness.channels.at(-1)!;
    const before = harness.invocationCount("projection_snapshot");
    channel.onmessage?.({ type: "delta", gen: 1, base_rev: 0, patch: [] });
    channel.onmessage?.({ type: "resync_required", gen: 1, reason: "gap" });
    await advance(20);
    expect(harness.invocationCount("projection_snapshot")).toBe(before);
    await advance(80);
    expect(harness.invocationCount("projection_snapshot")).toBe(before + 1);
  });
});

describe("streaming text and sendText", () => {
  it("streams assistant text, retains it on completed, then replaces it with final projection", async () => {
    const { service, harness } = setup();
    harness.seedSession(SESSION_A);
    const frames: ConversationTopicWireCandidate[] = [];
    service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_A });
    await advance(0);

    const sendEnvelope = makeEnvelope(
      "sendText",
      SESSION_A,
      { text: "你好" },
      { commandId: "cmd-send-1" },
    );
    const ack = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: sendEnvelope,
    });
    commandAckSchema.parse(ack);
    expect(ack.status).toBe("accepted");
    expect(typeof ack.revisionAtDecision).toBe("number");
    expect(ack.result).toEqual({
      type: "inputAccepted",
      delivery: "startNow",
      inputId: "cmd-send-1",
    });
    const submitInvocation = harness.lastInvocation("submit_intent");
    expect(submitInvocation?.args).toMatchObject({
      sessionId: SESSION_A,
      intent: { type: "send_message", text: "你好" },
    });
    await advance(40);
    const afterSend = framesFor(frames, SESSION_A).at(-1)!;
    const sentUserRow = afterSend.snapshot.rows.window.find((row) => row.kind === "userInput");
    expect(sentUserRow).toMatchObject({
      kind: "userInput",
      origin: "realUser",
      text: "你好",
      sourceCommandId: "cmd-send-1",
    });
    const sentHeader = afterSend.snapshot.rows.window.find((row) => row.kind === "turnHeader");
    expect(sentHeader).toMatchObject({ sourceCommandId: "cmd-send-1", state: "completedSuccess" });

    // Engine starts the turn.
    harness.updateSession(SESSION_A, { status: "running" });
    harness.notifyDelta(SESSION_A);
    await advance(100);
    const runningFrame = framesFor(frames, SESSION_A).at(-1)!;
    expect(runningFrame.snapshot.control).toMatchObject({
      phase: "running",
      canStop: true,
      sessionEnded: false,
    });
    expect(
      runningFrame.snapshot.rows.window.find((row) => row.kind === "turnHeader"),
    ).toMatchObject({ state: "running" });

    harness.emit("witcode://stream-delta", {
      sessionId: SESSION_A,
      turnId: "turn-1",
      step: 0,
      textDelta: "Hel",
    });
    await advance(40);
    const streamFrame1 = framesFor(frames, SESSION_A).at(-1)!;
    const tailRow1 = streamFrame1.snapshot.rows.window.at(-1);
    expect(tailRow1).toMatchObject({
      kind: "assistantText",
      state: "streaming",
      text: "Hel",
      rowId: 1_000_000,
      turnId: "turn-1",
    });
    harness.emit("witcode://stream-delta", {
      sessionId: SESSION_A,
      turnId: "turn-1",
      step: 0,
      textDelta: "lo",
    });
    await advance(40);
    const streamFrame2 = framesFor(frames, SESSION_A).at(-1)!;
    expect(streamFrame2.snapshot.rows.window.at(-1)).toMatchObject({
      kind: "assistantText",
      state: "streaming",
      text: "Hello",
      rowId: 1_000_000,
    });

    // completed keeps the tail until the projection carries the assistant message.
    harness.emit("witcode://stream-end", {
      sessionId: SESSION_A,
      turnId: "turn-1",
      reason: "completed",
    });
    await advance(40);
    const completedTailFrame = framesFor(frames, SESSION_A).at(-1)!;
    expect(completedTailFrame.snapshot.rows.window.at(-1)).toMatchObject({
      kind: "assistantText",
      state: "streaming",
      text: "Hello",
      rowId: 1_000_000,
    });

    harness.updateSession(SESSION_A, {
      status: "idle",
      messages: [rawUserMessage(0, "你好"), rawAssistantMessageFixed(1, "Hello")],
    });
    harness.notifyDelta(SESSION_A);
    await advance(100);
    const finalFrame = framesFor(frames, SESSION_A).at(-1)!;
    const assistantRows = finalFrame.snapshot.rows.window.filter(
      (row) => row.kind === "assistantText",
    );
    expect(assistantRows).toHaveLength(1);
    expect(assistantRows[0]).toMatchObject({
      kind: "assistantText",
      state: "complete",
      text: "Hello",
    });
    expect(assistantRows[0]?.rowId).toBeLessThan(1_000_000);
    expect(finalFrame.snapshot.control.phase).toBe("completedSuccess");
    expect(finalFrame.snapshot.control.canStop).toBe(false);

    // A cancelled stream drops the tail immediately (no streaming row flash).
    const secondSend = makeEnvelope(
      "sendText",
      SESSION_A,
      { text: "再试一次" },
      { commandId: "cmd-send-2" },
    );
    await service.sendConversationCommandV4({ workspacePath: WORKSPACE, envelope: secondSend });
    await advance(40);
    harness.updateSession(SESSION_A, { status: "running" });
    harness.notifyDelta(SESSION_A);
    await advance(100);
    harness.emit("witcode://stream-delta", {
      sessionId: SESSION_A,
      turnId: "turn-2",
      step: 0,
      textDelta: "草稿",
    });
    await advance(40);
    expect(framesFor(frames, SESSION_A).at(-1)!.snapshot.rows.window.at(-1)).toMatchObject({
      kind: "assistantText",
      state: "streaming",
      text: "草稿",
    });
    harness.emit("witcode://stream-end", {
      sessionId: SESSION_A,
      turnId: "turn-2",
      reason: "cancelled",
    });
    await advance(40);
    const cancelledFrame = framesFor(frames, SESSION_A).at(-1)!;
    expect(
      cancelledFrame.snapshot.rows.window.some(
        (row) => row.kind === "assistantText" && row.state === "streaming",
      ),
    ).toBe(false);
    expect(
      cancelledFrame.snapshot.rows.window.some(
        (row) => row.kind === "assistantText" && row.text === "草稿",
      ),
    ).toBe(false);
  });

  it("throws readable errors when submit_intent rejects and never fakes acceptance", async () => {
    const { service, harness } = setup();
    harness.seedSession(SESSION_A);
    harness.setSubmitError("密钥库未解锁：请先解锁密钥库");
    await expect(
      service.sendConversationCommandV4({
        workspacePath: WORKSPACE,
        envelope: makeEnvelope("sendText", SESSION_A, { text: "你好" }),
      }),
    ).rejects.toThrow("密钥库未解锁：请先解锁密钥库");
    expect(harness.mockSessions.get(SESSION_A)?.state.messages).toEqual([]);

    harness.setSubmitError("当前会话已有运行中的 turn");
    await expect(
      service.sendConversationCommandV4({
        workspacePath: WORKSPACE,
        envelope: makeEnvelope("sendText", SESSION_A, { text: "再来" }),
      }),
    ).rejects.toThrow("当前会话已有正在运行的任务，请先停止或等待完成");

    harness.setSubmitError(null);
    await expect(
      service.sendConversationCommandV4({
        workspacePath: WORKSPACE,
        envelope: makeEnvelope("sendText", SESSION_A, { text: "   " }),
      }),
    ).rejects.toThrow("消息内容不能为空");
    expect(harness.invocationCount("submit_intent")).toBe(2);
  });
});

function rawAssistantMessageFixed(index: number, content: string) {
  return {
    id: `m:${index}`,
    role: "assistant" as const,
    content,
    tool_calls: [],
    tool_call_id: null,
  };
}

describe("local commands", () => {
  it("handles local metadata/mode commands and rejects unsupported ones without throwing", async () => {
    const { service, harness } = setup();
    harness.seedSession(SESSION_A);
    const dispatchEvent = vi.fn();
    vi.stubGlobal("window", { dispatchEvent });
    const frames: ConversationTopicWireCandidate[] = [];
    service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_A });
    await advance(0);
    dispatchEvent.mockClear();

    const sendCommand = async (
      type: string,
      payload: Record<string, unknown>,
      commandId?: string,
    ) => {
      const ack = await service.sendConversationCommandV4({
        workspacePath: WORKSPACE,
        envelope: makeEnvelope(type, SESSION_A, payload, commandId ? { commandId } : {}),
      });
      commandAckSchema.parse(ack);
      expect(typeof ack.revisionAtDecision).toBe("number");
      return ack;
    };

    const renameAck = await sendCommand("renameSession", { title: "我的会话" });
    expect(renameAck.status).toBe("accepted");
    expect(dispatchEvent).toHaveBeenCalled();
    await advance(40);
    expect(framesFor(frames, SESSION_A).at(-1)!.snapshot.meta).toEqual({
      title: "我的会话",
      titleSource: "custom",
    });

    const deleteAck = await sendCommand("deleteSession", {});
    expect(deleteAck.status).toBe("accepted");
    expect(harness.mockSessions.has(SESSION_A)).toBe(true);

    const guideAck = await sendCommand("setFollowupMode", { mode: "guide" });
    expect(guideAck.status).toBe("accepted");
    await advance(40);
    expect(framesFor(frames, SESSION_A).at(-1)!.snapshot.config.followupMode).toBe("guide");
    const queueAck = await sendCommand("setFollowupMode", { mode: "queue" });
    expect(queueAck.status).toBe("accepted");
    await advance(40);
    expect(framesFor(frames, SESSION_A).at(-1)!.snapshot.config.followupMode).toBe("queue");

    const planAck = await sendCommand("switchCollaborationMode", { mode: "plan" });
    expect(planAck.status).toBe("accepted");
    await advance(40);
    expect(framesFor(frames, SESSION_A).at(-1)!.snapshot.config.mode).toBe("plan");
    const buildAck = await sendCommand("switchCollaborationMode", { mode: "build" });
    expect(buildAck.status).toBe("accepted");
    await advance(40);
    expect(framesFor(frames, SESSION_A).at(-1)!.snapshot.config.mode).toBe("build");

    for (const bypassMode of ["yolo", "guarded", "edit"]) {
      const ack = await sendCommand("switchCollaborationMode", { mode: bypassMode });
      expect(ack.status).toBe("rejected");
      expect(ack.reasonCode).toBe("witcode.unsupported");
      expect(ack.message).toContain("审批");
    }
    const invalidMode = await sendCommand("switchCollaborationMode", { mode: "bogus" });
    expect(invalidMode.status).toBe("rejected");
    expect(invalidMode.reasonCode).toBe("witcode.invalid_payload");

    for (const type of [
      "switchModelConfig",
      "compact",
      "snoozeInteractionAutoResolution",
      "notARealCommand",
    ]) {
      const ack = await sendCommand(type, {}, `cmd-${type}`);
      expect(ack.status).toBe("rejected");
      expect(ack.reasonCode).toBe("witcode.unsupported");
      expect(ack.message?.length ?? 0).toBeGreaterThan(0);
      expect(ack.result).toBeUndefined();
    }

    const emptyTitle = await sendCommand("renameSession", { title: "  " });
    expect(emptyTitle.status).toBe("rejected");
    expect(emptyTitle.reasonCode).toBe("witcode.invalid_payload");

    const malformed = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: {} as CommandEnvelope,
    });
    commandAckSchema.parse(malformed);
    expect(malformed.status).toBe("rejected");
    expect(malformed.reasonCode).toBe("witcode.invalid_payload");

    const missingSession = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: makeEnvelope("sendText", null, { text: "hi" }),
    });
    expect(missingSession.status).toBe("rejected");
    expect(missingSession.reasonCode).toBe("witcode.invalid_payload");
  });

  it("creates sessions from sess_ ids, strips the prefix, sends firstInput and returns inputAccepted info", async () => {
    const { service, harness } = setup();
    const dispatchEvent = vi.fn();
    vi.stubGlobal("window", { dispatchEvent });
    const underlyingUuid = "33333333-3333-4333-8333-333333333333";
    const createEnvelope = makeEnvelope(
      "createSession",
      null,
      {
        workspaceId: WORKSPACE,
        config: { followupMode: "guide", mode: "plan" },
        firstInput: {
          text: "帮我看看",
          modelSelection: {
            providerId: "p-input",
            modelId: "m-input",
            options: { reasoningLevel: "high" },
          },
        },
      },
      { commandId: "cmd-create-1" },
    );
    const payloadWithSessionId = {
      ...(createEnvelope.payload as Record<string, unknown>),
      sessionId: `sess_${underlyingUuid}`,
    };
    const ack = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: { ...createEnvelope, payload: payloadWithSessionId } as CommandEnvelope,
    });
    commandAckSchema.parse(ack);
    expect(ack.status).toBe("accepted");
    expect(ack.result).toEqual({
      type: "createSession",
      sessionId: underlyingUuid,
      input: { delivery: "startNow", inputId: "cmd-create-1" },
    });
    const openInvocation = harness.lastInvocation("projection_open");
    expect(openInvocation?.args).toMatchObject({
      sessionId: underlyingUuid,
      workspacePath: WORKSPACE,
    });
    const submitInvocation = harness.lastInvocation("submit_intent");
    expect(submitInvocation?.args).toMatchObject({
      sessionId: underlyingUuid,
      intent: { type: "send_message", text: "帮我看看" },
    });
    expect(dispatchEvent).toHaveBeenCalled();

    const frames: ConversationTopicWireCandidate[] = [];
    service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: underlyingUuid });
    await advance(0);
    const snapshot = framesFor(frames, underlyingUuid).at(-1)!.snapshot;
    expect(snapshot.sessionId).toBe(underlyingUuid);
    expect(snapshot.meta).toEqual({ title: "帮我看看", titleSource: "default" });
    expect(snapshot.config).toMatchObject({
      provider: "p-input",
      model: "m-input",
      thought: "high",
      followupMode: "guide",
      mode: "plan",
    });
    expect(snapshot.rows.window.find((row) => row.kind === "userInput")).toMatchObject({
      kind: "userInput",
      text: "帮我看看",
      sourceCommandId: "cmd-create-1",
    });

    const secondAck = await service.sendConversationCommandV4({
      workspacePath: WORKSPACE,
      envelope: makeEnvelope("createSession", null, {
        workspaceId: WORKSPACE,
        sessionId: "sess_not-a-uuid",
      }),
    });
    commandAckSchema.parse(secondAck);
    expect(secondAck.status).toBe("accepted");
    if (secondAck.result?.type !== "createSession") throw new Error("expected createSession result");
    expect(secondAck.result.sessionId).not.toBe("sess_not-a-uuid");
    expect(secondAck.result.input).toBeUndefined();
    expect(/^[0-9a-f-]{36}$/u.test(secondAck.result.sessionId)).toBe(true);
  });

  it("returns schema-valid query placeholders", async () => {
    const { service, harness } = setup();
    harness.seedSession(SESSION_A, { messages: [rawUserMessage(0, "hi")], last_seq: 4 });
    const result = await service.queryConversationCommandsV4({
      workspacePath: WORKSPACE,
      commands: [
        { sessionId: SESSION_A, commandId: "cmd-1" },
        { sessionId: null, commandId: "cmd-2" },
      ],
    });
    const parsed = commandsQueryResultSchema.parse(result);
    expect(parsed.results).toEqual([
      { key: { sessionId: SESSION_A, commandId: "cmd-1" }, result: "unknown" },
      { key: { sessionId: null, commandId: "cmd-2" }, result: "unknown" },
    ]);

    const rows = await service.conversationRowsRangeV4({
      workspacePath: WORKSPACE,
      sessionId: SESSION_A,
      limit: 20,
    });
    expect(v4ConversationRowsRangeResultSchema.parse(rows)).toEqual({
      rows: [],
      atSeq: 0,
      atRevision: 0,
      atLogEpoch: "witcode-1",
      hasMore: false,
    });

    const plans = await service.conversationPlansV4({
      workspacePath: WORKSPACE,
      sessionId: SESSION_A,
    });
    expect(v4ConversationPlansResultSchema.parse(plans)).toEqual({
      plans: [],
      atSeq: 0,
      atLogEpoch: "witcode-1",
    });
  });

  it("cleans up listeners and subscriptions on disposeAll", async () => {
    const { service, harness } = setup();
    const frames: ConversationTopicWireCandidate[] = [];
    service.onDynamicConversationFrame({ workspacePath: WORKSPACE })((frame) =>
      frames.push(frame),
    );
    await service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_A });
    await advance(0);
    expect(frames).toHaveLength(1);
    expect(harness.listenerCount("witcode://stream-delta")).toBe(1);
    expect(harness.listenerCount("witcode://stream-end")).toBe(1);
    expect(harness.listenerCount("witcode://approval-requested")).toBe(1);

    service.disposeAll();
    expect(harness.unlistenCalls).toBe(3);
    expect(harness.listenerCount("witcode://stream-delta")).toBe(0);
    expect(harness.listenerCount("witcode://approval-requested")).toBe(0);

    harness.emit("witcode://stream-delta", {
      sessionId: SESSION_A,
      turnId: "turn-1",
      step: 0,
      textDelta: "after-dispose",
    });
    await advance(40);
    expect(frames).toHaveLength(1);
    await expect(
      service.subscribeConversationV4({ workspacePath: WORKSPACE, sessionId: SESSION_A }),
    ).rejects.toThrow("已释放");
    await expect(
      service.unsubscribeConversationV4({ workspacePath: WORKSPACE, subscriptionId: "x" }),
    ).resolves.toBeUndefined();
  });
});
