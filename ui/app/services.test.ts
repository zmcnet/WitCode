import { describe, expect, it } from "vitest";
import type { IServiceAccessor, ZCodeTaskListQuery } from "@zcode/services";
import type {
  RustProviderConfig,
  RustSessionSummary,
  RustSettings,
  RustSettingsView,
} from "./services/rust.js";
import type { InvokeFn } from "./shared/tauri.js";
import type { StorageLike } from "./shared/storage.js";
import type { WindowEventTargetLike } from "./services/taskStore.js";
import { createWitCodeAccessor } from "./services/accessor.js";
import {
  MASKED_API_KEY,
  WITCODE_DEFAULT_MODEL_ID,
  WITCODE_DEFAULT_PROVIDER_ID,
  WITCODE_OPENAI_TEMPLATE_ID,
  projectIdForWorkspace,
  type WitCodeAppSettings,
} from "./services/mapping.js";
import { normalizeRustSettingsView } from "./services/rust.js";

const NOW = 1_700_000_000_000;

class MemoryStorage implements StorageLike {
  readonly values = new Map<string, string>();
  getItem(key: string): string | null {
    return this.values.get(key) ?? null;
  }
  setItem(key: string, value: string): void {
    this.values.set(key, value);
  }
  removeItem(key: string): void {
    this.values.delete(key);
  }
}

class FakeWindowTarget implements WindowEventTargetLike {
  readonly listeners = new Map<string, Set<(...args: any[]) => void>>();
  addEventListener(type: string, listener: (...args: any[]) => void): void {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(listener);
  }
  removeEventListener(type: string, listener: (...args: any[]) => void): void {
    this.listeners.get(type)?.delete(listener);
  }
  dispatch(type: string): void {
    for (const listener of [...(this.listeners.get(type) ?? [])]) {
      listener();
    }
  }
  listenerCount(type: string): number {
    return this.listeners.get(type)?.size ?? 0;
  }
}

interface InvokeCall {
  command: string;
  args?: Record<string, unknown>;
}

interface HarnessOptions {
  initialSettings?: Record<string, unknown>;
  sessions?: RustSessionSummary[];
  storage?: MemoryStorage;
  workspacePath?: string;
}

function createHarness(options: HarnessOptions = {}) {
  const calls: InvokeCall[] = [];
  const storage = options.storage ?? new MemoryStorage();
  const windowTarget = new FakeWindowTarget();
  const workspacePath = options.workspacePath ?? "/ws";
  let idCounter = 0;
  let providerTestResponse: unknown = { ok: true, latency_ms: 12, model: "default" };

  let settings: RustSettingsView = normalizeRustSettingsView({
    version: 1,
    active_provider: null,
    providers: [],
    workspace_root: workspacePath,
    session_budget_usd: null,
    max_steps_per_turn: 16,
    system_prompt: "默认系统提示",
    memory_policy: {
      auto_extract: "ask",
      require_review: false,
      inject_top_k: 10,
      min_score: 0.7,
      incognito_default: false,
      scopes_enabled: ["user", "project"],
      rust_marker: "keep",
    },
    streaming_enabled: true,
    secrets: { initialized: true, unlocked: true },
    configured_providers: [],
    ...options.initialSettings,
  });
  const secretIds = new Set<string>(settings.configured_providers);
  let sessions: RustSessionSummary[] = options.sessions ? [...options.sessions] : [];

  function settingsView(): RustSettingsView {
    return {
      ...settings,
      secrets: { initialized: true, unlocked: true },
      configured_providers: [...secretIds],
    };
  }

  function validateRustSettings(next: RustSettings): void {
    if (!next || typeof next !== "object") throw new Error("missing settings");
    const allowed = new Set([
      "version",
      "active_provider",
      "providers",
      "workspace_root",
      "session_budget_usd",
      "max_steps_per_turn",
      "system_prompt",
      "memory_policy",
      "streaming_enabled",
    ]);
    for (const key of Object.keys(next)) {
      if (!allowed.has(key)) throw new Error(`unknown field: ${key}`);
    }
    if (
      next.active_provider &&
      !next.providers.some((provider) => provider.id === next.active_provider)
    ) {
      throw new Error("active_provider must exist in providers");
    }
    for (const provider of next.providers) {
      if (!/^[a-z0-9-]{1,40}$/.test(provider.id)) throw new Error("invalid provider id");
      if (!provider.model || !provider.model.trim()) throw new Error("model required");
      try {
        const parsed = new URL(provider.base_url);
        if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
          throw new Error("bad protocol");
        }
      } catch {
        throw new Error("invalid base_url");
      }
      if (!provider.context_window || provider.context_window <= 0) {
        throw new Error("context_window must be positive");
      }
      if (
        !provider.max_input_tokens ||
        provider.max_input_tokens <= 0 ||
        provider.max_input_tokens > provider.context_window
      ) {
        throw new Error("invalid max_input_tokens");
      }
      if (
        !provider.max_output_tokens ||
        provider.max_output_tokens <= 0 ||
        provider.max_output_tokens > provider.context_window
      ) {
        throw new Error("invalid max_output_tokens");
      }
    }
  }

  const invoke: InvokeFn = async <T,>(
    command: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    calls.push({ command, args });
    switch (command) {
      case "settings_get":
        return settingsView() as T;
      case "settings_save": {
        const next = args?.settings as RustSettings;
        validateRustSettings(next);
        settings = normalizeRustSettingsView({
          ...next,
          secrets: { initialized: true, unlocked: true },
          configured_providers: [],
        });
        return null as T;
      }
      case "secrets_set_api_key": {
        const providerId = String(args?.providerId ?? "");
        const apiKey = String(args?.apiKey ?? "");
        if (!providerId || !apiKey) throw new Error("providerId/apiKey required");
        secretIds.add(providerId);
        return null as T;
      }
      case "secrets_clear_api_key": {
        secretIds.delete(String(args?.providerId ?? ""));
        return null as T;
      }
      case "provider_test":
        return providerTestResponse as T;
      case "session_list":
        return [...sessions] as T;
      case "zcode_workspace_ensure":
        return { path: workspacePath, created: false } as T;
      case "zcode_system_info":
        return { homedir: "/home/tester", platform: "linux" } as T;
      case "zcode_fs_stat": {
        const path = String(args?.path ?? "");
        if (path === "/missing") throw new Error("ENOENT");
        return {
          path,
          type: path.endsWith(".txt") ? "file" : "directory",
          size: 42,
          mtimeMs: 1234,
        } as T;
      }
      case "zcode_fs_readdir": {
        const path = String(args?.path ?? "");
        return {
          entries: [
            { name: "README.md", path: `${path}/README.md`, type: "file" },
            { name: "src", path: `${path}/src`, type: "directory" },
          ],
        } as T;
      }
      case "zcode_fs_read_text": {
        const path = String(args?.path ?? "");
        return {
          path,
          content: "hello",
          offset: 0,
          bytesRead: 5,
          totalBytes: 5,
          truncated: false,
          isBinary: false,
        } as T;
      }
      default:
        throw new Error(`unexpected command ${command}`);
    }
  };

  const agentCalls: Array<{ workspacePath: string }> = [];
  const fakeAgent = {
    initialize: async () => ({ available: true }),
    disposeAll: () => {},
    syncAppRuntimePreferences: async () => {},
  } as unknown as IServiceAccessor["zcodeAgentService"];

  const accessor = createWitCodeAccessor({
    invoke,
    storage,
    now: () => NOW,
    randomId: () => `rand${++idCounter}`,
    workspacePath,
    windowTarget,
    autoRefresh: false,
    createAgentService: (agentOptions) => {
      agentCalls.push(agentOptions);
      return fakeAgent;
    },
  });

  return {
    accessor,
    services: accessor.services,
    calls,
    storage,
    windowTarget,
    agentCalls,
    fakeAgent,
    getSettings: () => settings,
    secretIds,
    commandCalls: (command: string) =>
      calls.filter((call) => call.command === command),
    setSessions(next: RustSessionSummary[]) {
      sessions = [...next];
    },
    setProviderTestResponse(value: unknown) {
      providerTestResponse = value;
    },
  };
}

const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

function makeSession(overrides: Partial<RustSessionSummary> = {}): RustSessionSummary {
  return {
    id: "s1",
    title: "Alpha Task",
    workspace: "/ws",
    createdAt: "2026-01-01T00:00:00.000Z",
    updatedAt: "2026-01-02T00:00:00.000Z",
    status: "active",
    lastSeq: 3,
    running: false,
    ...overrides,
  };
}

describe("WitCode service accessor: startup gates", () => {
  it("exposes all startup-gate services with safe values and stable instances", async () => {
    const harness = createHarness();
    const { services } = harness;

    expect(services).toBe(harness.accessor.services);
    expect(services.settingService.get).toBe(harness.services.settingService.get);
    expect(harness.agentCalls).toEqual([{ workspacePath: "/ws" }]);
    expect(services.zcodeAgentService).toBe(harness.fakeAgent);

    const appSettings = await services.settingService.get();
    expect(appSettings.recentProjects).toEqual([]);
    expect(appSettings.locale).toBe("zh-CN");
    expect(appSettings.providerFamilyDomain).toBe("zai");
    expect(appSettings.providerFamilyDomainMigrated).toBe(true);
    expect(appSettings.lastActiveWorkspace).toBeNull();
    expect(appSettings.lastWorkspaceSession).toEqual([]);
    expect(
      (appSettings as unknown as Record<string, unknown>).systemPrompt,
    ).toBe("默认系统提示");
    expect(
      (appSettings as unknown as Record<string, unknown>).streamingEnabled,
    ).toBe(true);

    await expect(services.oauthService.restoreCachedSessionState()).resolves.toEqual({
      status: "signed-out",
    });
    await expect(services.oauthService.getProviders()).resolves.toEqual([]);
    await expect(services.oauthService.getActiveProvider()).resolves.toBeNull();
    await expect(services.oauthService.restoreCachedSession()).resolves.toBeNull();
    const oauthDispose = services.oauthService.onDidChangeSession(() => {});
    expect(typeof oauthDispose.dispose).toBe("function");
    oauthDispose.dispose();
    await expect(services.oauthService.logout()).resolves.toBeUndefined();

    await expect(services.credentialService.inspectStore()).resolves.toEqual({
      status: "healthy",
    });
    await expect(services.credentialService.load("x")).resolves.toBeNull();

    const modelView = await services.modelSelectionService.getView();
    expect(modelView.providers).toHaveLength(1);
    expect(modelView.providers[0]!.providerId).toBe(WITCODE_DEFAULT_PROVIDER_ID);
    expect(modelView.providers[0]!.models.length).toBeGreaterThan(0);
    expect(modelView.preferredSelection).toEqual({
      providerId: WITCODE_DEFAULT_PROVIDER_ID,
      modelId: WITCODE_DEFAULT_MODEL_ID,
      options: { reasoningLevel: "disabled" },
    });

    const modelDispose = services.modelSelectionService.onDidChange(() => {});
    expect(typeof modelDispose.dispose).toBe("function");
    modelDispose.dispose();

    const providerDispose = services.providerSettingsService.onDidChange(() => {});
    expect(typeof providerDispose.dispose).toBe("function");
    providerDispose.dispose();
    const providerView1 = await services.providerSettingsService.getView();
    expect(providerView1.providers).toHaveLength(1);
    expect(providerView1.providers[0]!.models).toHaveLength(1);
    expect(providerView1.providers[0]!.executable).toBe(false);
    expect(
      providerView1.providerTemplates.some(
        (template) => template.templateId === WITCODE_OPENAI_TEMPLATE_ID,
      ),
    ).toBe(true);
    const providerView2 = await services.providerSettingsService.refresh("test");
    expect(providerView2.revision).toBeGreaterThan(providerView1.revision);

    const broadcastDispose = services.broadcastService.onMessage(() => {});
    expect(typeof broadcastDispose.dispose).toBe("function");
    broadcastDispose.dispose();
    await expect(services.botsService.syncAppRuntimePreferences({} as never)).resolves.toBeUndefined();

    const dynamicWorkflow = await services.codingPlanSubscriptionService.getDynamicWorkflowClientConfig();
    expect(dynamicWorkflow).toMatchObject({
      mode: "disabled",
      enabled: false,
      source: "default",
      offeredMode: "disabled",
    });
    const offPeak = await services.codingPlanSubscriptionService.getOffPeakClientConfig();
    expect(offPeak.enabled).toBe(false);
    expect(offPeak.modelSelectionView.providers.length).toBeGreaterThan(0);
    const entitlement = await services.usageStatsService.getEntitlementSnapshot();
    expect(entitlement.authenticated).toBe(false);
    expect(entitlement.unavailableReason).toBe("not_authenticated");

    harness.accessor.dispose();
  });
});

describe("settingService adapter", () => {
  it("updates Rust-mapped fields with complete settings, keeps memory_policy, persists prefs and notifies provider views", async () => {
    const harness = createHarness();
    const { services } = harness;
    await services.settingService.get();
    const baseline = await services.providerSettingsService.getView();
    const modelBaseline = await services.modelSelectionService.getView();
    const providerRevisions: number[] = [];
    const modelRevisions: number[] = [];
    const disposeProvider = services.providerSettingsService.onDidChange((view) =>
      providerRevisions.push(view.revision),
    );
    const disposeModel = services.modelSelectionService.onDidChange((view) =>
      modelRevisions.push(view.revision),
    );

    await services.settingService.update({
      systemPrompt: "新的系统提示",
      streamingEnabled: false,
      locale: "en-US",
      recentProjects: ["/a", "", "/b"],
      customZcodeField: { nested: true },
    } as never);

    const saveCalls = harness.commandCalls("settings_save");
    expect(saveCalls).toHaveLength(1);
    const saved = saveCalls[0]!.args?.settings as RustSettings;
    expect(saved.system_prompt).toBe("新的系统提示");
    expect(saved.streaming_enabled).toBe(false);
    expect(saved.memory_policy).toEqual(
      expect.objectContaining({ rust_marker: "keep" }),
    );
    expect(saved.workspace_root).toBe("/ws");
    expect(saved.providers).toEqual([]);
    expect("secrets" in saved).toBe(false);
    expect("configured_providers" in saved).toBe(false);

    expect(providerRevisions.length).toBeGreaterThan(0);
    expect(providerRevisions.at(-1)!).toBeGreaterThan(baseline.revision);
    expect(modelRevisions.length).toBeGreaterThan(0);
    expect(modelRevisions.at(-1)!).toBeGreaterThan(modelBaseline.revision);
    disposeProvider.dispose();
    disposeModel.dispose();

    const updated = (await services.settingService.get()) as unknown as WitCodeAppSettings;
    expect(updated.locale).toBe("en-US");
    expect(updated.recentProjects).toEqual(["/a", "/b"]);
    expect(updated.systemPrompt).toBe("新的系统提示");
    expect(updated.streamingEnabled).toBe(false);
    expect((updated as unknown as Record<string, unknown>).customZcodeField).toEqual({
      nested: true,
    });
    expect(updated.lastActiveWorkspace).toBeNull();
    expect(updated.lastWorkspaceSession).toEqual([]);

    // localStorage 持久化 ZCode 专有字段与 Rust 映射字段
    const rawStored = harness.storage.getItem("witcode.zcode.settings.v1");
    expect(rawStored).toBeTruthy();
    const parsedStored = JSON.parse(rawStored!) as Record<string, unknown>;
    expect(parsedStored.locale).toBe("en-US");
    expect(parsedStored.customZcodeField).toEqual({ nested: true });
    expect("systemPrompt" in parsedStored).toBe(false);
    expect("lastActiveWorkspace" in parsedStored).toBe(false);

    const harness2 = createHarness({ storage: harness.storage });
    const restored = await harness2.services.settingService.get();
    expect(restored.locale).toBe("en-US");
    expect(restored.recentProjects).toEqual(["/a", "/b"]);
    expect(restored.lastActiveWorkspace).toBeNull();
    harness2.accessor.dispose();

    harness.accessor.dispose();
  });

  it("does not call settings_save for ZCode-only updates and rejects invalid updates before saving", async () => {
    const harness = createHarness();
    const { services } = harness;
    await services.settingService.update({ locale: "en-US" } as never);
    expect(harness.commandCalls("settings_save")).toHaveLength(0);

    await expect(
      services.settingService.update({ sessionBudgetUsd: 0 } as never),
    ).rejects.toThrow(/会话预算/);
    await expect(
      services.settingService.update({ systemPrompt: "x".repeat(65_537) } as never),
    ).rejects.toThrow(/65536/);
    expect(harness.commandCalls("settings_save")).toHaveLength(0);

    await expect(
      services.settingService.updateDataBaseDir("/new-data"),
    ).rejects.toThrow(/暂不支持/);

    await expect(
      services.settingService.update(
        { locale: "ja-JP" } as never,
        {
          providerFamilyDomain: "bigmodel",
          providerFamilyConnectionSelections: undefined,
          providerFamilyDomainUpdatedAt: 0,
        } as never,
      ),
    ).rejects.toThrow(/设置已被修改/);

    await services.settingService.update(
      { locale: "ko-KR" } as never,
      {
        providerFamilyDomain: "zai",
        providerFamilyConnectionSelections: undefined,
        providerFamilyDomainUpdatedAt: 0,
      } as never,
    );
    expect((await services.settingService.get()).locale).toBe("ko-KR");

    harness.accessor.dispose();
  });

  it("maps user instructions to Rust system_prompt", async () => {
    const harness = createHarness();
    const { services } = harness;
    const instructions = await services.settingService.getUserInstructions();
    expect(instructions.content).toBe("默认系统提示");
    expect(instructions.filePath).toBeTruthy();

    const saved = await services.settingService.saveUserInstructions("用户自定义指令");
    expect(saved.filePath).toBe(instructions.filePath);
    expect(harness.commandCalls("settings_save")).toHaveLength(1);
    expect((await services.settingService.getUserInstructions()).content).toBe(
      "用户自定义指令",
    );

    await expect(
      services.settingService.saveUserInstructions("x".repeat(65_537)),
    ).rejects.toThrow(/65536/);
    harness.accessor.dispose();
  });
});

describe("providerSettingsService / modelSelectionService adapter", () => {
  it("runs the full provider lifecycle", async () => {
    const harness = createHarness();
    const { services } = harness;

    // 1) 无真实 Provider 时编辑合成默认 Provider：仅内存草稿
    const draftView = await services.providerSettingsService.savePersonalProviderOverlay(
      WITCODE_DEFAULT_PROVIDER_ID,
      {
        group: "standard-personal",
        api: { type: "openai-chat-completions" },
        access: { type: "api-key" },
      },
      { providerName: "草稿名称" },
    );
    expect(draftView.providers[0]!.providerName).toBe("草稿名称");
    expect(harness.commandCalls("settings_save")).toHaveLength(0);

    await expect(
      services.providerSettingsService.savePersonalProviderOverlay(
        WITCODE_DEFAULT_PROVIDER_ID,
        {
          group: "standard-personal",
          api: { type: "openai-chat-completions", baseUrl: "ftp://invalid" },
          access: { type: "api-key" },
        },
      ),
    ).rejects.toThrow(/Base URL/);

    await expect(
      services.providerSettingsService.createPersonalProvider({
        templateId: "unknown-template",
      }),
    ).rejects.toThrow(/未知的供应商模板/);

    // 2) 创建真实 Provider
    const created = await services.providerSettingsService.createPersonalProvider({
      templateId: WITCODE_OPENAI_TEMPLATE_ID,
      providerName: "My OpenAI",
      locale: "zh-CN",
    });
    const providerId = created.providerId;
    let saved = harness.commandCalls("settings_save").at(-1)!.args?.settings as RustSettings;
    expect(saved.active_provider).toBe(providerId);
    expect(saved.providers).toHaveLength(1);
    expect(created.view.providers).toHaveLength(1);
    expect(created.view.providers[0]!.executable).toBe(true);

    // 3) 保存 Base URL + API Key + 名称 → secrets_set_api_key + settings_save
    const configuredView = await services.providerSettingsService.savePersonalProviderOverlay(
      providerId,
      {
        group: "standard-personal",
        api: { type: "openai-chat-completions", baseUrl: "https://api.example.com/v1" },
        access: { type: "api-key", apiKey: "sk-live" },
      },
      { providerName: "Renamed OpenAI" },
    );
    expect(harness.commandCalls("secrets_set_api_key")).toEqual([
      { command: "secrets_set_api_key", args: { providerId, apiKey: "sk-live" } },
    ]);
    saved = harness.commandCalls("settings_save").at(-1)!.args?.settings as RustSettings;
    expect(saved.providers[0]).toMatchObject({
      id: providerId,
      display_name: "Renamed OpenAI",
      base_url: "https://api.example.com/v1",
    });
    const providerView = configuredView.providers.find((p) => p.providerId === providerId)!;
    expect(providerView.providerName).toBe("Renamed OpenAI");
    expect(providerView.executable).toBe(true);
    expect(
      (providerView.effectiveConfig.access as { apiKey?: string } | undefined)?.apiKey,
    ).toBe(MASKED_API_KEY);
    expect("apiKey" in (providerView.personalConfig?.access ?? {})).toBe(false);
    expect(providerView.models[0]!.executable).toBe(true);

    const modelSelection = await services.modelSelectionService.getView();
    expect(modelSelection.preferredSelection).toEqual({
      providerId,
      modelId: WITCODE_DEFAULT_MODEL_ID,
      options: { reasoningLevel: "disabled" },
    });

    // 4) 连通性测试
    await expect(
      services.providerSettingsService.testModelConnectivity({
        workspacePath: "/ws",
        providerId,
        modelId: WITCODE_DEFAULT_MODEL_ID,
      }),
    ).resolves.toEqual({ success: true });
    expect(harness.commandCalls("provider_test")).toHaveLength(1);

    harness.setProviderTestResponse({ ok: false, error: "unauthorized" });
    await expect(
      services.providerSettingsService.testModelConnectivity({
        workspacePath: "/ws",
        providerId,
        modelId: WITCODE_DEFAULT_MODEL_ID,
      }),
    ).resolves.toEqual({ success: false, error: { message: "unauthorized" } });
    await expect(
      services.providerSettingsService.testModelConnectivity({
        workspacePath: "/ws",
        providerId,
        modelId: "missing-model",
      }),
    ).resolves.toMatchObject({
      success: false,
      error: { code: "model-unavailable" },
    });

    // 5) 重命名模型
    const renamedView = await services.providerSettingsService.renamePersonalModel(
      providerId,
      WITCODE_DEFAULT_MODEL_ID,
      "gpt-4o",
    );
    expect(renamedView.providers[0]!.models[0]!.modelId).toBe("gpt-4o");
    saved = harness.commandCalls("settings_save").at(-1)!.args?.settings as RustSettings;
    expect(saved.providers[0]!.model).toBe("gpt-4o");
    expect(
      (await services.modelSelectionService.getView()).preferredSelection?.modelId,
    ).toBe("gpt-4o");

    // 6) 保存模型草稿（上下文窗口 / 最大输出）
    const draftSaved = await services.providerSettingsService.savePersonalModelDraft({
      providerId,
      originalModelId: "gpt-4o",
      nextModelId: "gpt-4o-mini",
      personalConfig: {
        properties: { contextWindow: 128_000 },
        optionSpecs: {
          reasoningLevel: { values: ["disabled"], map: "{}" },
          maxOutputTokens: { max: 16_000, map: '{"max_tokens":maxOutputTokens}' },
        },
      },
      basedOnRevision: renamedView.revision,
    });
    expect(draftSaved.providers[0]!.models[0]!.modelId).toBe("gpt-4o-mini");
    saved = harness.commandCalls("settings_save").at(-1)!.args?.settings as RustSettings;
    expect(saved.providers[0]).toMatchObject({
      model: "gpt-4o-mini",
      context_window: 128_000,
      max_input_tokens: 128_000,
      max_output_tokens: 16_000,
    });

    // 7) 单模型限制
    await expect(
      services.providerSettingsService.addPersonalModel(
        providerId,
        "another-model",
        { enabled: true } as never,
      ),
    ).rejects.toThrow(/仅支持一个模型/);
    const sameModelView = await services.providerSettingsService.addPersonalModel(
      providerId,
      "gpt-4o-mini",
      {
        properties: { contextWindow: 64_000 },
        optionSpecs: { maxOutputTokens: { max: 8_000, map: '{"max_tokens":maxOutputTokens}' } },
      } as never,
    );
    expect(sameModelView.providers[0]!.models[0]!.modelId).toBe("gpt-4o-mini");
    saved = harness.commandCalls("settings_save").at(-1)!.args?.settings as RustSettings;
    expect(saved.providers[0]).toMatchObject({
      context_window: 64_000,
      max_input_tokens: 64_000,
      max_output_tokens: 8_000,
    });

    await expect(
      services.providerSettingsService.deletePersonalModel(providerId, "gpt-4o-mini"),
    ).rejects.toThrow(/至少保留一个模型/);
    await expect(
      services.providerSettingsService.setPersonalModelEnabled(providerId, "gpt-4o-mini", false),
    ).rejects.toThrow(/暂不支持/);
    await expect(
      services.providerSettingsService.setPersonalModelEnabled(providerId, "gpt-4o-mini", true),
    ).resolves.toBeDefined();

    const resolved = await services.providerSettingsService.resolveModelConfig({
      providerId,
      modelId: "gpt-4o-mini",
    });
    expect(resolved.issues).toEqual([]);
    expect(resolved.inheritedConfig.properties?.contextWindow).toBe(64_000);
    expect(resolved.effectiveConfig.enabled).toBe(true);

    // 8) 删除 Provider → 清密钥 + 回退合成默认 Provider
    const deletedView = await services.providerSettingsService.deletePersonalProvider(providerId);
    expect(harness.commandCalls("secrets_clear_api_key")).toHaveLength(1);
    saved = harness.commandCalls("settings_save").at(-1)!.args?.settings as RustSettings;
    expect(saved.providers).toEqual([]);
    expect(saved.active_provider).toBeNull();
    expect(deletedView.providers).toHaveLength(1);
    expect(deletedView.providers[0]!.providerId).toBe(WITCODE_DEFAULT_PROVIDER_ID);
    expect(deletedView.providers[0]!.executable).toBe(false);
    const fallbackSelection = await services.modelSelectionService.getView();
    expect(fallbackSelection.providers[0]!.providerId).toBe(WITCODE_DEFAULT_PROVIDER_ID);
    expect(fallbackSelection.preferredSelection?.options?.reasoningLevel).toBe("disabled");

    harness.accessor.dispose();
  });
});

describe("zcodeTaskService / projectService / fileService adapter", () => {
  it("maps sessions to project tree, filters drafts and supports memory mutations with workspace events", async () => {
    const harness = createHarness({
      sessions: [
        makeSession({ id: "draft", title: "新会话", lastSeq: 1 }),
        makeSession({ id: "s1", title: "Alpha Task" }),
        makeSession({ id: "s2", title: "Beta Running", running: true }),
      ],
    });
    const { services } = harness;

    const tree = await services.projectService!.readTree();
    expect(tree.projects).toHaveLength(1);
    expect(tree.projects[0]!.id).toBe(projectIdForWorkspace("/ws"));
    expect(tree.projects[0]!.roots[0]).toEqual({
      rootPath: "/ws",
      position: 0,
      isPrimary: true,
    });
    expect(tree.tasks.map((task) => task.taskId)).toEqual(["s1", "s2"]);
    expect(tree.tasks[0]).toMatchObject({
      taskId: "s1",
      title: "Alpha Task",
      hostId: "local",
      pinned: false,
      archived: false,
      mode: "default",
      createdAt: Date.UTC(2026, 0, 1),
      updatedAt: Date.UTC(2026, 0, 2),
    });
    expect(tree.tasks[1]!.status).toBe("running");

    const draftMeta = await services.zcodeTaskService.getTaskMeta({
      taskId: "draft",
      workspacePath: "/ws",
    });
    expect(draftMeta).toMatchObject({ taskId: "draft", title: "新会话" });
    expect(
      await services.zcodeTaskService.getTaskMeta({ taskId: "unknown", workspacePath: "/ws" }),
    ).toBeNull();

    expect((await services.zcodeTaskService.listTasks({ workspacePath: "/ws" })).map((t) => t.taskId)).toEqual([
      "s1",
      "s2",
    ]);
    await expect(services.zcodeTaskService.listPinnedTaskIds()).resolves.toEqual([]);
    await expect(services.zcodeTaskService.listPinnedTasks({ workspacePath: "/ws" })).resolves.toEqual([]);
    await expect(services.zcodeTaskService.listArchivedTasks({ workspacePath: "/ws" })).resolves.toEqual([]);
    await expect(services.zcodeTaskService.listDeletedTaskIds({ workspacePath: "/ws" })).resolves.toEqual([]);
    await expect(services.zcodeTaskService.listActiveTaskIds({ workspacePath: "/ws" })).resolves.toEqual(["s2"]);

    const events: Array<{ type: string; reason?: string; taskId?: string; workspacePath?: string }> = [];
    const workspaceEvent = services.zcodeTaskService.onDynamicWorkspaceEvent({
      workspacePath: "/ws",
    });
    const disposeEvent = workspaceEvent((event) => {
      events.push(event as unknown as (typeof events)[number]);
    });
    expect(typeof disposeEvent.dispose).toBe("function");

    const renamed = await services.zcodeTaskService.renameTask({
      taskId: "s1",
      workspacePath: "/ws",
      title: "Renamed Task",
    });
    expect(renamed.title).toBe("Renamed Task");
    expect(renamed.titleOverridden).toBe(true);
    expect(events.at(-1)).toMatchObject({
      type: "workspace_task_list_changed",
      workspacePath: "/ws",
      taskId: "s1",
      reason: "task_title_changed",
    });

    await services.zcodeTaskService.setTaskPinned({
      taskId: "s1",
      workspacePath: "/ws",
      pinned: true,
    });
    expect((await services.zcodeTaskService.listTasks({ workspacePath: "/ws" })).map((t) => t.taskId)).toEqual(["s2"]);
    await expect(services.zcodeTaskService.listPinnedTaskIds()).resolves.toEqual(["s1"]);
    const pinnedList = await services.zcodeTaskService.listTaskList({
      kind: "pinned",
      workspaceScopes: [{ workspacePath: "/ws" }],
      sortBy: "updated",
    });
    expect(pinnedList.items.map((item) => item.taskId)).toEqual(["s1"]);
    expect(pinnedList.total).toBe(1);
    expect(pinnedList.hasMore).toBe(false);

    const unreadMeta = await services.zcodeTaskService.setTaskUnread({
      taskId: "s1",
      workspacePath: "/ws",
      unread: true,
    });
    expect(unreadMeta.unreadAt).toBe(NOW);
    await expect(
      services.zcodeTaskService.setTaskUnread({
        taskId: "s1",
        workspacePath: "/ws",
        unread: false,
        expectedUnreadAt: 123,
      }),
    ).rejects.toThrow("task-unread-state-changed");
    const readMeta = await services.zcodeTaskService.setTaskUnread({
      taskId: "s1",
      workspacePath: "/ws",
      unread: false,
      expectedUnreadAt: NOW,
    });
    expect(readMeta.unreadAt).toBeUndefined();

    await services.zcodeTaskService.archiveTask({ taskId: "s1", workspacePath: "/ws" });
    expect(
      (await services.zcodeTaskService.listArchivedTasks({ workspacePath: "/ws" })).map((t) => t.taskId),
    ).toEqual(["s1"]);
    expect(await services.zcodeTaskService.listPinnedTaskIds()).toEqual([]);
    const archivedQuery: ZCodeTaskListQuery = {
      kind: "archived",
      workspaceScopes: "host",
      sortBy: "created",
    };
    expect(
      (await services.zcodeTaskService.listTaskList(archivedQuery)).items.map((item) => item.taskId),
    ).toEqual(["s1"]);

    // 预览与永久删除（内存层）
    const preview = await services.zcodeTaskService.previewArchivedTaskDeletion({
      taskId: "s1",
      workspacePath: "/ws",
    });
    expect(preview.sessionId).toBe("s1");
    expect(preview.blockedReason).toBeUndefined();
    const deletedResult = await services.zcodeTaskService.permanentlyDeleteArchivedTask({
      taskId: "s1",
      workspacePath: "/ws",
      revision: preview.revision,
      operationId: "op-1",
    });
    expect(deletedResult.status).toBe("deleted");
    await expect(services.zcodeTaskService.listDeletedTaskIds({ workspacePath: "/ws" })).resolves.toEqual(["s1"]);

    await services.zcodeTaskService.deleteTask({ taskId: "s2", workspacePath: "/ws" });
    expect((await services.projectService!.readTree()).tasks.map((task) => task.taskId)).toEqual([]);

    const queryAll = await services.zcodeTaskService.listTaskList({
      kind: "all",
      workspaceScopes: [{ workspacePath: "/ws" }],
      sortBy: "created",
      limit: 10,
    });
    expect(queryAll.items.map((item) => item.taskId)).toEqual([]);
    const emptyScope = await services.zcodeTaskService.listTaskList({
      kind: "all",
      workspaceScopes: [],
      sortBy: "created",
    });
    expect(emptyScope).toEqual({ items: [], total: 0, hasMore: false });

    disposeEvent.dispose();
    harness.accessor.dispose();
  });

  it("refreshes sessions on witcode:sessions-changed window event and emits workspace change events", async () => {
    const harness = createHarness({ sessions: [makeSession({ id: "s1", title: "One" })] });
    const { services } = harness;
    const events: Array<{ type: string; reason?: string; taskId?: string }> = [];
    const disposeEvent = services.zcodeTaskService.onDynamicWorkspaceEvent("/ws")(
      (event) => {
        events.push(event as unknown as (typeof events)[number]);
      },
    );

    await services.zcodeTaskService.listTasks({ workspacePath: "/ws" });
    const beforeCalls = harness.commandCalls("session_list").length;
    events.length = 0;

    harness.setSessions([
      makeSession({ id: "s1", title: "One" }),
      makeSession({ id: "s-new", title: "新会话标题" }),
    ]);
    harness.windowTarget.dispatch("witcode:sessions-changed");
    await flush();

    expect(harness.commandCalls("session_list").length).toBeGreaterThan(beforeCalls);
    expect(events.some((event) => event.reason === "task_meta_changed")).toBe(true);
    const list = await services.zcodeTaskService.listTasks({ workspacePath: "/ws" });
    expect(list.map((task) => task.taskId)).toEqual(["s1", "s-new"]);

    disposeEvent.dispose();
    harness.accessor.dispose();
    expect(harness.windowTarget.listenerCount("witcode:sessions-changed")).toBe(0);

    const afterDisposeCalls = harness.commandCalls("session_list").length;
    harness.windowTarget.dispatch("witcode:sessions-changed");
    await flush();
    expect(harness.commandCalls("session_list").length).toBe(afterDisposeCalls);
  });

  it("implements project and file system services on top of zcode_* Rust commands", async () => {
    const harness = createHarness({ sessions: [makeSession()] });
    const { services } = harness;

    const ensured = await services.fileService.ensureConversationWorkspace();
    expect(ensured).toEqual({
      path: "/ws",
      created: false,
      workspacePurpose: "conversation",
    });
    await expect(services.fileService.createDefaultWorkspace()).resolves.toEqual({ path: "/ws" });

    const entries = await services.fileService.readdir({ path: "/ws", includeHidden: true });
    expect(entries).toEqual([
      { name: "README.md", path: "/ws/README.md", type: "file" },
      { name: "src", path: "/ws/src", type: "directory" },
    ]);
    expect(harness.commandCalls("zcode_fs_readdir").at(-1)?.args).toEqual({
      path: "/ws",
      includeHidden: true,
    });

    const stat = await services.fileService.stat({ path: "/ws/README.txt" });
    expect(stat).toEqual({ path: "/ws/README.txt", type: "file", size: 42, mtimeMs: 1234 });
    const checks = await services.fileService.checkFilesExist({
      paths: ["/ws", "/missing"],
    });
    expect(checks).toEqual([
      { path: "/ws", exists: true },
      { path: "/missing", exists: false },
    ]);
    await expect(services.fileService.resolvePath({ path: "/ws/a" })).resolves.toBe("/ws/a");

    const slice = await services.fileService.readTextFile({
      path: "/ws/a.txt",
      offset: 1,
      length: 5,
    });
    expect(slice).toMatchObject({
      path: "/ws/a.txt",
      content: "hello",
      offset: 0,
      truncated: false,
      isBinary: false,
    });

    await expect(services.fileService.searchWorkspaceFiles({
      rootPath: "/ws",
      query: "x",
    })).resolves.toEqual([]);
    await expect(services.fileService.listWorkspaceFilesLength({ rootPath: "/ws" })).resolves.toBe(0);
    await expect(
      services.fileService.listWorkspaceFilesRange({ rootPath: "/ws", offset: 0, length: 10 }),
    ).resolves.toBe("");

    const dir = await services.projectService!.readDirectory({ path: "/ws", includeHidden: false });
    expect(dir.path).toBe("/ws");
    expect(dir.entries).toHaveLength(2);

    const prepared = await services.projectService!.prepareSession();
    expect(prepared).toEqual({
      workspacePath: "/ws",
      additionalDirectories: [],
      projectId: projectIdForWorkspace("/ws"),
    });

    const saved = await services.projectService!.saveProject({
      roots: ["/new/workspace"],
      name: "New Workspace",
      reuseExistingRoot: true,
    });
    expect(saved.id).toBe(projectIdForWorkspace("/new/workspace"));
    expect(saved.name).toBe("New Workspace");
    expect(saved.roots).toEqual([
      { rootPath: "/new/workspace", position: 0, isPrimary: true },
    ]);
    expect(harness.accessor.getWorkspacePath()).toBe("/new/workspace");
    const treeAfterSave = await services.projectService!.readTree();
    expect(treeAfterSave.projects[0]!.roots[0]!.rootPath).toBe("/new/workspace");
    expect((await services.projectService!.prepareSession()).workspacePath).toBe("/new/workspace");

    const directories = await services.projectService!.resolveSessionDirectories({
      taskId: "s1",
      workspacePath: "/ws",
    });
    expect(directories).toEqual({
      workspacePath: "/ws",
      additionalDirectories: [],
      projectId: projectIdForWorkspace("/ws"),
    });

    await expect(services.projectService!.deleteProject("x")).rejects.toThrow(/尚未接入/);

    harness.accessor.dispose();
  });

  it("provides safe system/session/oauth/broadcast/git fallbacks", async () => {
    const harness = createHarness();
    const { services } = harness;

    await expect(services.systemService.info()).resolves.toEqual({
      homedir: "/home/tester",
      platform: "linux",
    });
    await expect(services.systemService.listIntegratedTerminalShells()).resolves.toEqual([]);

    const presentation = await services.zcodeSessionService.readWorkspacePresentation({
      workspacePath: "/ws",
    });
    expect(presentation).toEqual({
      workspace: { workspacePath: "/ws", workspaceKey: "/ws" },
      mode: "build",
      slashCommands: [],
    });
    await expect(
      services.zcodeSessionService.readSession({ workspacePath: "/ws", sessionId: "s1" }),
    ).rejects.toThrow(/sessionNotFound/);
    const sessionInit = await services.zcodeSessionService.initializeWorkspace({
      workspacePath: "/ws",
    });
    expect(sessionInit.available).toBe(true);

    const messages: Array<{ channel: string; payload: unknown }> = [];
    const disposeMsg = services.broadcastService.onMessage((message) => {
      messages.push(message);
    });
    await expect(
      services.broadcastService.send({ channel: "state:locale", payload: "en-US" }),
    ).resolves.toBeUndefined();
    // 单窗口下 send 不回环给本窗口；onMessage 订阅本身同步可用。
    expect(messages).toEqual([]);
    disposeMsg.dispose();

    const lease = await services.broadcastService.acquireClaim("key-1");
    expect(lease.status).toBe("acquired");
    if (lease.status === "acquired") {
      await expect(services.broadcastService.acquireClaim("key-1")).resolves.toMatchObject({
        status: "busy",
      });
      await services.broadcastService.releaseClaim(lease.lease);
    }
    await expect(services.broadcastService.tryClaim("key-2")).resolves.toBe(true);
    await expect(services.broadcastService.tryClaim("key-2")).resolves.toBe(false);

    const gitSummary = await services.gitService.getRepositorySummary({ workspacePath: "/ws" });
    expect(gitSummary).toMatchObject({
      workspacePath: "/ws",
      isGitAvailable: false,
      isRepository: false,
      branchName: null,
    });

    await expect(
      services.fileService.readMediaPreview({ path: "/ws/a.png" }),
    ).rejects.toThrow(/尚未在 WitCode 桌面适配层中实现/);
    await expect(
      services.terminalService.create({ cwd: "/ws" } as never),
    ).rejects.toThrow(/尚未在 WitCode 桌面适配层中实现/);
    const customEventDispose = services.oauthService.onDidChangeSession(() => {});
    expect(typeof customEventDispose.dispose).toBe("function");
    customEventDispose.dispose();

    harness.accessor.dispose();
  });
});
