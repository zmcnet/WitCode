import { describe, expect, it, vi } from "vitest";
import type { IServiceAccessor } from "@zcode/services";
import type { InvokeFn } from "./shared/tauri.js";
import { createWitCodeAccessor } from "./services/accessor.js";
import {
  WITCODE_OPENAI_TEMPLATE_ID,
  MASKED_API_KEY,
} from "./services/mapping.js";
import {
  normalizeRustSettingsView,
  stripSettingsView,
  type RustSecretsStatus,
  type RustSettings,
  type RustSettingsView,
} from "./services/rust.js";
import {
  applyWitcodeRuntimeSettingsPatch,
  extractWitcodeRuntimeSettings,
  getSecretsStatus,
  getWitcodeRuntimeSettings,
  initializeSecrets,
  isWitcodeSettingsFormDirty,
  lockSecrets,
  normalizeSecretsStatus,
  parseWitcodeRuntimeSettingsForm,
  runtimeSettingsToForm,
  saveWitcodeRuntimeSettings,
  unlockSecrets,
  validateWitcodeRuntimeSettingsPatch,
} from "./services/witcodeSettings.js";

const NOW = 1_700_000_000_000;

interface InvokeCall {
  command: string;
  args?: Record<string, unknown>;
}

const BASE_SETTINGS = {
  version: 1,
  active_provider: null,
  providers: [],
  workspace_root: "/ws",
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
  },
  streaming_enabled: true,
};

function createHarness(
  options: {
    initial?: Partial<RustSettingsView>;
    secrets?: RustSecretsStatus;
  } = {},
) {
  const calls: InvokeCall[] = [];
  let secrets: RustSecretsStatus = options.secrets
    ? { ...options.secrets }
    : { initialized: false, unlocked: false };
  const initialView = normalizeRustSettingsView({
    ...BASE_SETTINGS,
    secrets,
    configured_providers: [],
    ...options.initial,
  });
  const configured = new Set<string>(initialView.configured_providers);
  let stored: RustSettings = stripSettingsView(initialView);

  const view = (): RustSettingsView => ({
    ...stored,
    secrets: { ...secrets },
    // 与 Rust 一致：密钥库锁定时 configured_providers 为空。
    configured_providers: secrets.unlocked ? [...configured] : [],
  });

  const invoke: InvokeFn = async <T,>(
    command: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    calls.push({ command, args });
    switch (command) {
      case "settings_get":
        return view() as T;
      case "settings_save": {
        const next = args?.settings as RustSettings;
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
        if (
          next.session_budget_usd !== null &&
          (!Number.isFinite(next.session_budget_usd) || next.session_budget_usd <= 0)
        ) {
          throw new Error(
            "保存设置失败：invalid setting session_budget_usd: must be a finite positive number when set",
          );
        }
        stored = {
          ...next,
          max_steps_per_turn: Math.min(64, Math.max(1, Math.trunc(next.max_steps_per_turn))),
        };
        return null as T;
      }
      case "secrets_status":
        return { ...secrets } as T;
      case "secrets_initialize": {
        const password = String(args?.password ?? "");
        if (secrets.initialized) throw "密钥库已解锁，无需重复初始化";
        if (password.length < 8) {
          throw "初始化密钥库失败：password must be at least 8 characters";
        }
        secrets = { initialized: true, unlocked: true };
        return null as T;
      }
      case "secrets_unlock": {
        const password = String(args?.password ?? "");
        if (password !== "password123") {
          throw "解锁密钥库失败：unable to unlock secrets store";
        }
        secrets = { initialized: true, unlocked: true };
        return null as T;
      }
      case "secrets_lock":
        secrets = { initialized: true, unlocked: false };
        return null as T;
      case "secrets_set_api_key": {
        if (!secrets.unlocked) throw "密钥库未解锁：请先解锁密钥库";
        const providerId = String(args?.providerId ?? "");
        const apiKey = String(args?.apiKey ?? "");
        if (!providerId || !apiKey) throw "providerId/apiKey required";
        configured.add(providerId);
        return null as T;
      }
      case "secrets_clear_api_key": {
        if (!secrets.unlocked) throw "密钥库未解锁：请先解锁密钥库";
        configured.delete(String(args?.providerId ?? ""));
        return null as T;
      }
      case "session_list":
        return [] as T;
      case "zcode_workspace_ensure":
        return { path: "/ws", created: false } as T;
      case "zcode_system_info":
        return { homedir: "/home/tester", platform: "linux" } as T;
      default:
        throw new Error(`unexpected command ${command}`);
    }
  };

  const disposeAll = vi.fn();
  const agentService = {
    initialize: async () => ({ available: true }),
    disposeAll,
  } as unknown as IServiceAccessor["zcodeAgentService"];
  let idCounter = 0;
  const accessor = createWitCodeAccessor({
    invoke,
    storage: null,
    now: () => NOW,
    randomId: () => `r${++idCounter}`,
    workspacePath: "/ws",
    windowTarget: null,
    autoRefresh: false,
    agentService,
  });

  return {
    accessor,
    services: accessor.services,
    calls,
    disposeAll,
    commandCalls: (command: string) => calls.filter((call) => call.command === command),
  };
}

describe("witcodeSettings pure mappings", () => {
  const sampleView = (): RustSettingsView =>
    normalizeRustSettingsView({
      ...BASE_SETTINGS,
      providers: [
        {
          id: "p1",
          display_name: "Provider 1",
          protocol: "openai_compatible",
          base_url: "https://api.example.com/v1",
          model: "default",
          context_window: 128_000,
          max_input_tokens: 128_000,
          max_output_tokens: 8_192,
        },
      ],
      active_provider: "p1",
      streaming_enabled: false,
      max_steps_per_turn: 8,
      session_budget_usd: 2.5,
      workspace_root: "/workspace",
      secrets: { initialized: true, unlocked: false },
      configured_providers: ["p1"],
    });

  it("extracts runtime fields and round-trips forms with dirty tracking", () => {
    const view = sampleView();
    const settings = extractWitcodeRuntimeSettings(view);
    expect(settings).toEqual({
      streaming_enabled: false,
      max_steps_per_turn: 8,
      session_budget_usd: 2.5,
      workspace_root: "/workspace",
    });

    const form = runtimeSettingsToForm(settings);
    expect(form).toEqual({
      streamingEnabled: false,
      maxSteps: "8",
      budgetUsd: "2.5",
      workspaceRoot: "/workspace",
    });
    expect(isWitcodeSettingsFormDirty(form, { ...form })).toBe(false);
    expect(isWitcodeSettingsFormDirty(form, { ...form, maxSteps: "9" })).toBe(true);
    expect(isWitcodeSettingsFormDirty(form, { ...form, streamingEnabled: true })).toBe(true);

    expect(parseWitcodeRuntimeSettingsForm(form)).toEqual({ ok: true, settings });
    expect(
      parseWitcodeRuntimeSettingsForm({
        ...form,
        budgetUsd: "   ",
        workspaceRoot: "  ",
      }),
    ).toEqual({
      ok: true,
      settings: {
        streaming_enabled: false,
        max_steps_per_turn: 8,
        session_budget_usd: null,
        workspace_root: null,
      },
    });
    expect(
      parseWitcodeRuntimeSettingsForm({ ...form, budgetUsd: "12.5", workspaceRoot: " /a " }),
    ).toEqual({
      ok: true,
      settings: {
        streaming_enabled: false,
        max_steps_per_turn: 8,
        session_budget_usd: 12.5,
        workspace_root: "/a",
      },
    });
  });

  it("rejects invalid step counts and budgets", () => {
    const base = {
      streamingEnabled: true,
      maxSteps: "16",
      budgetUsd: "",
      workspaceRoot: "",
    };
    for (const maxSteps of ["", "0", "65", "1.5", "-2", "abc"]) {
      const parsed = parseWitcodeRuntimeSettingsForm({ ...base, maxSteps });
      expect(parsed.ok).toBe(false);
      if (!parsed.ok) {
        expect(parsed.field).toBe("maxSteps");
        expect(parsed.message).toMatch(/1 到 64/);
      }
    }
    for (const budgetUsd of ["0", "-1", "abc", "Infinity"]) {
      const parsed = parseWitcodeRuntimeSettingsForm({ ...base, budgetUsd });
      expect(parsed.ok).toBe(false);
      if (!parsed.ok) {
        expect(parsed.field).toBe("budget");
        expect(parsed.message).toMatch(/会话预算/);
      }
    }
    expect(parseWitcodeRuntimeSettingsForm({ ...base, maxSteps: "1" }).ok).toBe(true);
    expect(parseWitcodeRuntimeSettingsForm({ ...base, maxSteps: "64" }).ok).toBe(true);
  });

  it("validates patches and preserves untouched Rust settings", () => {
    expect(
      validateWitcodeRuntimeSettingsPatch({
        streaming_enabled: true,
        workspace_root: "  /next  ",
        session_budget_usd: null,
      }),
    ).toEqual({
      streaming_enabled: true,
      workspace_root: "/next",
      session_budget_usd: null,
    });
    expect(validateWitcodeRuntimeSettingsPatch({ workspace_root: "   " })).toEqual({
      workspace_root: null,
    });
    expect(() => validateWitcodeRuntimeSettingsPatch({ max_steps_per_turn: 0 })).toThrow(/1 到 64/);
    expect(() => validateWitcodeRuntimeSettingsPatch({ max_steps_per_turn: 65 })).toThrow(/1 到 64/);
    expect(() => validateWitcodeRuntimeSettingsPatch({ max_steps_per_turn: 2.5 })).toThrow(/1 到 64/);
    expect(() => validateWitcodeRuntimeSettingsPatch({ max_steps_per_turn: "8" })).toThrow(/1 到 64/);
    expect(() => validateWitcodeRuntimeSettingsPatch({ session_budget_usd: 0 })).toThrow(/会话预算/);
    expect(() => validateWitcodeRuntimeSettingsPatch({ session_budget_usd: -1 })).toThrow(/会话预算/);
    expect(() => validateWitcodeRuntimeSettingsPatch({ streaming_enabled: "yes" })).toThrow(/布尔/);
    expect(() => validateWitcodeRuntimeSettingsPatch({ workspace_root: 42 })).toThrow(/工作区根目录/);

    const view = sampleView();
    const next = applyWitcodeRuntimeSettingsPatch(view, {
      streaming_enabled: true,
      max_steps_per_turn: 32,
      session_budget_usd: 1.25,
      workspace_root: "/workspace-2",
    });
    expect(next.streaming_enabled).toBe(true);
    expect(next.max_steps_per_turn).toBe(32);
    expect(next.session_budget_usd).toBe(1.25);
    expect(next.workspace_root).toBe("/workspace-2");
    expect(next.providers).toEqual(view.providers);
    expect(next.active_provider).toBe("p1");
    expect(next.system_prompt).toBe(view.system_prompt);
    expect(next.memory_policy).toEqual(view.memory_policy);
    expect("secrets" in next).toBe(false);
    expect("configured_providers" in next).toBe(false);
  });

  it("normalizes secrets status defensively", () => {
    expect(normalizeSecretsStatus({ initialized: true, unlocked: false })).toEqual({
      initialized: true,
      unlocked: false,
    });
    expect(() => normalizeSecretsStatus({ initialized: "yes" })).toThrow(/密钥库状态/);
    expect(() => normalizeSecretsStatus(null)).toThrow(/密钥库状态/);
  });
});

describe("witcodeSettings service helpers", () => {
  it("reads and saves runtime settings through the shared store and notifies ZCode subscribers", async () => {
    const harness = createHarness({
      initial: {
        streaming_enabled: true,
        max_steps_per_turn: 12,
        session_budget_usd: 3,
        workspace_root: "/ws",
      },
    });
    const { services } = harness;

    await expect(getWitcodeRuntimeSettings(services)).resolves.toEqual({
      streaming_enabled: true,
      max_steps_per_turn: 12,
      session_budget_usd: 3,
      workspace_root: "/ws",
    });

    await services.providerSettingsService.getView();
    const providerRevisions: number[] = [];
    const modelRevisions: number[] = [];
    const providerSub = services.providerSettingsService.onDidChange((view) =>
      providerRevisions.push(view.revision),
    );
    const modelSub = services.modelSelectionService.onDidChange((view) =>
      modelRevisions.push(view.revision),
    );

    const saved = await saveWitcodeRuntimeSettings(services, {
      streaming_enabled: false,
      max_steps_per_turn: 24,
      session_budget_usd: null,
      workspace_root: "  /new/ws  ",
    });
    expect(saved).toEqual({
      streaming_enabled: false,
      max_steps_per_turn: 24,
      session_budget_usd: null,
      workspace_root: "/new/ws",
    });

    const saveCalls = harness.commandCalls("settings_save");
    expect(saveCalls).toHaveLength(1);
    const payload = saveCalls[0]!.args?.settings as RustSettings;
    expect(payload).toMatchObject({
      streaming_enabled: false,
      max_steps_per_turn: 24,
      session_budget_usd: null,
      workspace_root: "/new/ws",
      system_prompt: "默认系统提示",
    });
    expect(payload.memory_policy).toEqual(
      expect.objectContaining({ scopes_enabled: ["user", "project"] }),
    );
    expect("secrets" in payload).toBe(false);
    expect("configured_providers" in payload).toBe(false);

    // D1 的 settingsStore 缓存已被刷新：settingService 读到的 AppSettings 同步更新。
    const appSettings = (await services.settingService.get()) as unknown as Record<
      string,
      unknown
    >;
    expect(appSettings.streamingEnabled).toBe(false);
    expect(appSettings.maxStepsPerTurn).toBe(24);
    expect(appSettings.sessionBudgetUsd).toBeNull();
    expect(appSettings.workspaceRoot).toBe("/new/ws");

    // ZCode provider / model 视图订阅者已收到新的 revision。
    expect(providerRevisions.length).toBeGreaterThan(0);
    expect(modelRevisions.length).toBeGreaterThan(0);
    expect(providerRevisions.at(-1)!).toBeGreaterThan(1);
    expect(modelRevisions.at(-1)!).toBeGreaterThan(1);

    // 校验在调用 settings_save 之前失败。
    const callsBefore = harness.commandCalls("settings_save").length;
    await expect(
      saveWitcodeRuntimeSettings(services, { max_steps_per_turn: 65 }),
    ).rejects.toThrow(/1 到 64/);
    expect(harness.commandCalls("settings_save")).toHaveLength(callsBefore);

    providerSub.dispose();
    modelSub.dispose();
    harness.accessor.dispose();
  });

  it("initializes, locks and unlocks the secrets vault and refreshes provider views", async () => {
    const harness = createHarness();
    const { services } = harness;

    await expect(getSecretsStatus(services)).resolves.toEqual({
      initialized: false,
      unlocked: false,
    });
    await expect(initializeSecrets(services, "")).rejects.toThrow("请输入主密码");
    expect(harness.commandCalls("secrets_initialize")).toHaveLength(0);

    const providerRevisions: number[] = [];
    const modelRevisions: number[] = [];
    const providerSub = services.providerSettingsService.onDidChange((view) =>
      providerRevisions.push(view.revision),
    );
    const modelSub = services.modelSelectionService.onDidChange((view) =>
      modelRevisions.push(view.revision),
    );

    await expect(initializeSecrets(services, "short")).rejects.toThrow(/初始化密钥库失败/);
    await initializeSecrets(services, "password123");
    expect(harness.commandCalls("secrets_initialize").at(-1)!.args).toEqual({
      password: "password123",
    });
    await expect(getSecretsStatus(services)).resolves.toEqual({
      initialized: true,
      unlocked: true,
    });
    expect(providerRevisions.length).toBeGreaterThan(0);
    expect(modelRevisions.length).toBeGreaterThan(0);

    await lockSecrets(services);
    expect(harness.commandCalls("secrets_lock")).toHaveLength(1);
    await expect(getSecretsStatus(services)).resolves.toEqual({
      initialized: true,
      unlocked: false,
    });

    await expect(unlockSecrets(services, "")).rejects.toThrow("请输入主密码");
    await expect(unlockSecrets(services, "wrong-password")).rejects.toThrow(
      /解锁密钥库失败/,
    );
    await unlockSecrets(services, "password123");
    await expect(getSecretsStatus(services)).resolves.toEqual({
      initialized: true,
      unlocked: true,
    });
    expect(providerRevisions.length).toBeGreaterThan(1);
    expect(modelRevisions.length).toBeGreaterThan(1);

    providerSub.dispose();
    modelSub.dispose();
    harness.accessor.dispose();
  });

  it("appends vault setup guidance when saving an API key fails and keeps success path unchanged", async () => {
    const harness = createHarness({ secrets: { initialized: true, unlocked: false } });
    const { services } = harness;

    const created = await services.providerSettingsService.createPersonalProvider({
      templateId: WITCODE_OPENAI_TEMPLATE_ID,
      providerName: "My API",
    });
    const providerId = created.providerId;
    const overlay = {
      group: "standard-personal",
      api: { type: "openai-chat-completions", baseUrl: "https://api.example.com/v1" },
      access: { type: "api-key", apiKey: "sk-test" },
    } as const;

    let lockedError: unknown;
    try {
      await services.providerSettingsService.savePersonalProviderOverlay(
        providerId,
        overlay,
        { providerName: "My API" },
      );
    } catch (error) {
      lockedError = error;
    }
    expect(lockedError).toBeInstanceOf(Error);
    const lockedMessage = (lockedError as Error).message;
    expect(lockedMessage).toContain("保存供应商 API Key 失败：");
    expect(lockedMessage).toContain("密钥库未解锁");
    expect(lockedMessage).toContain("请先在 设置 → WitCode → 密钥库 初始化并解锁");

    await unlockSecrets(services, "password123");
    const unlockedView = await services.providerSettingsService.savePersonalProviderOverlay(
      providerId,
      overlay,
      { providerName: "My API" },
    );
    const unlockedProvider = unlockedView.providers.find(
      (provider) => provider.providerId === providerId,
    )!;
    expect(
      (unlockedProvider.effectiveConfig.access as { apiKey?: string } | undefined)?.apiKey,
    ).toBe(MASKED_API_KEY);
    expect(harness.commandCalls("secrets_set_api_key").at(-1)?.args).toEqual({
      providerId,
      apiKey: "sk-test",
    });

    // 锁定后刷新视图，不再显示“已配置”掩码。
    await lockSecrets(services);
    const lockedView = await services.providerSettingsService.getView();
    const lockedProvider = lockedView.providers.find(
      (provider) => provider.providerId === providerId,
    )!;
    expect(
      (lockedProvider.effectiveConfig.access as { apiKey?: string } | undefined)?.apiKey,
    ).toBeUndefined();

    harness.accessor.dispose();
  });
});

describe("accessor fallbacks for migration and task groups", () => {
  it("reports empty settings-sync discovery and handles the first-run prompt as a no-op", async () => {
    const harness = createHarness();
    const { services } = harness;

    await expect(services.settingsSyncService.getFirstRunPromptState()).resolves.toEqual({
      handled: false,
    });
    await expect(
      services.settingsSyncService.detect({ workspacePath: "/ws", intent: "firstRun" }),
    ).resolves.toEqual({ agents: [] });
    await expect(
      services.settingsSyncService.markFirstRunPromptHandled(),
    ).resolves.toBeUndefined();
    // 对应 useSettingsSync 的空发现路径：detect → agents.length === 0 →
    // markFirstRunPromptHandled → 不打开迁移向导。
    const discovery = await services.settingsSyncService.detect({ workspacePath: "/ws" });
    expect(discovery.agents).toHaveLength(0);
    await expect(services.settingsSyncService.markFirstRunPromptHandled()).resolves.toBeUndefined();

    await expect(
      services.settingsSyncService.getClaudeAgentsFileMigrationStatus({ workspacePath: "/ws" }),
    ).resolves.toMatchObject({
      supported: false,
      unavailableReason: "missingSource",
    });
    await expect(
      services.settingsSyncService.importSelected({
        workspacePath: "/ws",
        selections: [],
      }),
    ).rejects.toThrow(/暂不支持/);
    harness.accessor.dispose();
  });

  it("provides a valid empty task-group structure and rejects real grouping mutations", async () => {
    const harness = createHarness();
    const { services } = harness;
    const taskGroupService = services.taskGroupService!;

    expect(taskGroupService).toBeTruthy();
    const first = await taskGroupService.read();
    expect(first).toEqual({ groups: [], members: [], order: [] });
    const second = await taskGroupService.read();
    expect(second).toEqual(first);
    expect(second).not.toBe(first);
    expect(second.groups).not.toBe(first.groups);

    const task = { hostId: "local", workspacePath: "/ws", taskId: "task-1" };
    await expect(
      taskGroupService.admit({
        tasks: [task],
        placement: { task, groupId: null, creationId: "creation-1" },
      }),
    ).resolves.toBeUndefined();
    expect(await taskGroupService.read()).toEqual(first);

    await expect(taskGroupService.save({ title: "新分组" })).rejects.toThrow(
      "WitCode 暂不支持任务分组",
    );
    await expect(
      taskGroupService.move({
        node: { type: "group", groupId: "g1" },
        sourceGroupId: null,
        groupId: null,
      }),
    ).rejects.toThrow("WitCode 暂不支持任务分组");
    await expect(taskGroupService.ungroup("g1")).rejects.toThrow(
      "WitCode 暂不支持任务分组",
    );

    harness.accessor.dispose();
  });
});

describe("accessor dispose", () => {
  it("disposes zcodeAgentService resources exactly once", () => {
    const harness = createHarness();
    expect(harness.disposeAll).not.toHaveBeenCalled();

    harness.accessor.dispose();
    expect(harness.disposeAll).toHaveBeenCalledTimes(1);

    harness.accessor.dispose();
    expect(harness.disposeAll).toHaveBeenCalledTimes(1);
  });

  it("tolerates an injected agent service without disposeAll", () => {
    const accessor = createWitCodeAccessor({
      invoke: async () => {
        throw new Error("no invoke expected");
      },
      storage: null,
      workspacePath: "/ws",
      windowTarget: null,
      autoRefresh: false,
      agentService: {
        initialize: async () => ({ available: true }),
      } as unknown as IServiceAccessor["zcodeAgentService"],
    });
    expect(() => accessor.dispose()).not.toThrow();
  });
});
