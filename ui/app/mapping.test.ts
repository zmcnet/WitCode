import { describe, expect, it } from "vitest";
import {
  MASKED_API_KEY,
  WITCODE_DEFAULT_MODEL_ID,
  WITCODE_DEFAULT_PROVIDER_ID,
  WITCODE_OPENAI_TEMPLATE_ID,
  buildModelConfig,
  buildModelSelectionView,
  buildProviderModels,
  buildProviderSettingsView,
  buildProjectTree,
  buildProviderTemplates,
  buildTaskMeta,
  computeZcodePreferenceChanges,
  createDefaultZcodeSettings,
  isEmptyDraftSession,
  mapRustSettingsToAppSettings,
  projectIdForWorkspace,
  projectNameForWorkspace,
  queryTaskList,
  resolveRustSettingsPatch,
  type TaskListCandidate,
  type WitCodeAppSettings,
} from "./services/mapping.js";
import {
  normalizeRustSessionSummary,
  normalizeRustSettingsView,
  parseTimestampMs,
  type RustProviderConfig,
  type RustSessionSummary,
  type RustSettingsView,
} from "./services/rust.js";

const NOW = 1_700_000_000_000;

function provider(overrides: Partial<RustProviderConfig> = {}): RustProviderConfig {
  return {
    id: "p1",
    display_name: "Provider One",
    protocol: "openai_compatible",
    base_url: "https://api.example.com/v1",
    model: "gpt-x",
    context_window: 64_000,
    max_input_tokens: 32_000,
    max_output_tokens: 4_096,
    cost_class: "standard",
    request_timeout_secs: 120,
    stream_idle_timeout_secs: 120,
    pricing: {
      input_per_mtok: 1,
      cached_input_per_mtok: 0.5,
      cache_write_per_mtok: 0,
      output_per_mtok: 2,
      currency: "USD",
      version: "user-v1",
    },
    ...overrides,
  };
}

function settingsView(overrides: Partial<Record<string, unknown>> = {}): RustSettingsView {
  return normalizeRustSettingsView({
    version: 1,
    active_provider: null,
    providers: [],
    workspace_root: "/workspace/project",
    session_budget_usd: null,
    max_steps_per_turn: 16,
    system_prompt: "base prompt",
    memory_policy: {
      auto_extract: "ask",
      require_review: false,
      inject_top_k: 10,
      min_score: 0.7,
      incognito_default: false,
      scopes_enabled: ["user", "project"],
      marker: "keep-me",
    },
    streaming_enabled: true,
    secrets: { initialized: true, unlocked: false },
    configured_providers: [],
    ...overrides,
  });
}

function session(overrides: Partial<RustSessionSummary> = {}): RustSessionSummary {
  return {
    id: "s1",
    title: "Alpha Task",
    workspace: "/workspace/project",
    createdAt: "2026-01-01T00:00:00.000Z",
    updatedAt: "2026-01-02T00:00:00.000Z",
    status: "active",
    lastSeq: 3,
    running: false,
    ...overrides,
  };
}

describe("settings mapping", () => {
  it("returns gate-safe defaults including no welcome screen", () => {
    const defaults = createDefaultZcodeSettings();
    expect(defaults.recentProjects).toEqual([]);
    expect(defaults.locale).toBe("zh-CN");
    expect(defaults.providerFamilyDomain).toBe("zai");
    expect(defaults.providerFamilyDomainMigrated).toBe(true);
    expect(defaults.lastActiveWorkspace).toBeNull();
    expect(defaults.lastWorkspaceSession).toEqual([]);
  });

  it("maps Rust settings and forces gate fields regardless of stored preferences", () => {
    const rust = settingsView({
      workspace_root: "/ws/root",
      session_budget_usd: 5,
      max_steps_per_turn: 24,
      system_prompt: "rust prompt",
      streaming_enabled: false,
    });
    const mapped = mapRustSettingsToAppSettings(
      rust,
      {
        locale: "en-US",
        recentProjects: ["/a", "/b", "/a"],
        lastActiveWorkspace: { workspacePath: "/old", kind: "local" } as never,
        lastWorkspaceSession: [],
        customZcodeField: { nested: true },
        providerFamilyDomain: "bigmodel",
        providerFamilyDomainMigrated: false,
      } as unknown as Partial<WitCodeAppSettings>,
      NOW,
    );

    expect(mapped.locale).toBe("en-US");
    expect(mapped.recentProjects).toEqual(["/a", "/b", "/a"]);
    expect(mapped.providerFamilyDomain).toBe("zai");
    expect(mapped.providerFamilyDomainMigrated).toBe(true);
    expect(mapped.lastActiveWorkspace).toBeNull();
    expect(mapped.lastWorkspaceSession).toEqual([]);
    expect(mapped.systemPrompt).toBe("rust prompt");
    expect(mapped.streamingEnabled).toBe(false);
    expect(mapped.workspaceRoot).toBe("/ws/root");
    expect(mapped.sessionBudgetUsd).toBe(5);
    expect(mapped.maxStepsPerTurn).toBe(24);
    expect((mapped as unknown as Record<string, unknown>).customZcodeField).toEqual({
      nested: true,
    });
  });

  it("falls back invalid stored locale and caps recent projects", () => {
    const mapped = mapRustSettingsToAppSettings(
      settingsView(),
      {
        locale: "xx-XX" as never,
        recentProjects: Array.from({ length: 15 }, (_, index) => `/p${index}`),
      },
      NOW,
    );
    expect(mapped.locale).toBe("zh-CN");
    expect(mapped.recentProjects).toHaveLength(10);
  });

  it("maps update patches onto a complete Rust Settings while preserving untouched fields", () => {
    const rust = settingsView({
      providers: [provider()],
      active_provider: "p1",
      configured_providers: ["p1"],
    });
    const result = resolveRustSettingsPatch(rust, {
      systemPrompt: "new prompt",
      streamingEnabled: false,
      workspaceRoot: "   ",
      sessionBudgetUsd: 12.5,
      maxStepsPerTurn: 999,
      locale: "en-US",
      lastActiveWorkspace: null,
    });

    expect(result.changedFields).toEqual([
      "system_prompt",
      "streaming_enabled",
      "workspace_root",
      "session_budget_usd",
      "max_steps_per_turn",
    ]);
    expect(result.nextRust).not.toBeNull();
    const next = result.nextRust!;
    expect(next.system_prompt).toBe("new prompt");
    expect(next.streaming_enabled).toBe(false);
    expect(next.workspace_root).toBeNull();
    expect(next.session_budget_usd).toBe(12.5);
    expect(next.max_steps_per_turn).toBe(64);
    expect(next.providers).toHaveLength(1);
    expect(next.active_provider).toBe("p1");
    expect(next.version).toBe(1);
    expect((next.memory_policy as Record<string, unknown>).marker).toBe("keep-me");
    expect("secrets" in next).toBe(false);
    expect("configured_providers" in next).toBe(false);
  });

  it("accepts snake_case aliases and reports no Rust change for ZCode-only patches", () => {
    const rust = settingsView();
    expect(resolveRustSettingsPatch(rust, { locale: "en-US" })).toEqual({
      nextRust: null,
      changedFields: [],
    });
    const result = resolveRustSettingsPatch(rust, { system_prompt: "x" });
    expect(result.nextRust?.system_prompt).toBe("x");
    expect(resolveRustSettingsPatch(rust, { systemPrompt: "base prompt" }).nextRust).toBeNull();
  });

  it("rejects invalid Rust-mapped values with Chinese errors", () => {
    const rust = settingsView();
    expect(() => resolveRustSettingsPatch(rust, { sessionBudgetUsd: 0 })).toThrow(/会话预算/);
    expect(() => resolveRustSettingsPatch(rust, { sessionBudgetUsd: -1 })).toThrow(/会话预算/);
    expect(() => resolveRustSettingsPatch(rust, { streamingEnabled: "yes" })).toThrow(/布尔/);
    expect(() =>
      resolveRustSettingsPatch(rust, { systemPrompt: "x".repeat(65_537) }),
    ).toThrow(/65536/);
    expect(() => resolveRustSettingsPatch(rust, { maxStepsPerTurn: 0 })).toThrow(/maxStepsPerTurn/);
  });

  it("extracts only persistable ZCode preference changes", () => {
    const changes = computeZcodePreferenceChanges({
      locale: "en-US",
      recentProjects: ["/a", "", "/b"],
      lastActiveWorkspace: { workspacePath: "/x" },
      lastWorkspaceSession: [],
      providerFamilyDomain: "bigmodel",
      providerFamilyDomainMigrated: false,
      systemPrompt: "ignored",
      oldKey: undefined,
    });
    expect(changes.updates).toEqual({ locale: "en-US", recentProjects: ["/a", "/b"] });
    expect(changes.removals).toEqual(["oldKey"]);
  });
});

describe("provider / model view mapping", () => {
  it("provides a visible synthetic default provider so startup gates pass with no providers", () => {
    const rust = settingsView({ providers: [], configured_providers: [] });
    const models = buildProviderModels(rust);
    expect(models).toHaveLength(1);
    expect(models[0]).toMatchObject({
      providerId: WITCODE_DEFAULT_PROVIDER_ID,
      providerName: "WitCode",
      templateId: WITCODE_OPENAI_TEMPLATE_ID,
      modelId: WITCODE_DEFAULT_MODEL_ID,
      synthetic: true,
      configured: false,
    });

    const modelConfig = buildModelConfig(models[0]!);
    expect(modelConfig.enabled).toBe(true);
    expect(modelConfig.optionSpecs.reasoningLevel.values.length).toBeGreaterThan(0);
    expect(modelConfig.optionSpecs.maxOutputTokens.max).toBeGreaterThan(0);
    expect(modelConfig.properties.supportsToolCall).toBe(true);

    const selectionView = buildModelSelectionView(models, null, 3);
    expect(selectionView.revision).toBe(3);
    expect(selectionView.providers).toHaveLength(1);
    expect(selectionView.providers[0]!.models).toHaveLength(1);
    expect(selectionView.preferredSelection).toEqual({
      providerId: WITCODE_DEFAULT_PROVIDER_ID,
      modelId: WITCODE_DEFAULT_MODEL_ID,
      options: { reasoningLevel: modelConfig.optionSpecs.reasoningLevel.values[0] },
    });

    const settingsViewResult = buildProviderSettingsView(models, 3);
    expect(settingsViewResult.providerTemplates.length).toBeGreaterThanOrEqual(1);
    const openAiTemplate = settingsViewResult.providerTemplates.find(
      (template) => template.templateId === WITCODE_OPENAI_TEMPLATE_ID,
    );
    expect(openAiTemplate?.config.api?.type).toBe("openai-chat-completions");
    expect(openAiTemplate?.config.api?.baseUrl).toBe("https://api.openai.com");
    expect(settingsViewResult.providers[0]!.providerId).toBe(WITCODE_DEFAULT_PROVIDER_ID);
    expect(settingsViewResult.providers[0]!.models[0]!.modelId).toBe(WITCODE_DEFAULT_MODEL_ID);
    expect(settingsViewResult.providers[0]!.executable).toBe(false);
    expect(settingsViewResult.providerOrder).toEqual([WITCODE_DEFAULT_PROVIDER_ID]);
    expect(buildProviderTemplates().some((t) => t.templateId === WITCODE_OPENAI_TEMPLATE_ID)).toBe(true);
  });

  it("maps real Rust providers, configured flags and active_provider preference", () => {
    const rust = settingsView({
      active_provider: "p2",
      providers: [
        provider(),
        provider({
          id: "p2",
          display_name: "Provider Two",
          protocol: "anthropic",
          base_url: "https://api.anthropic.com",
          model: "claude-x",
          context_window: 200_000,
          max_input_tokens: 150_000,
          max_output_tokens: 16_000,
        }),
      ],
      configured_providers: ["p2"],
    });
    const models = buildProviderModels(rust);
    expect(models).toHaveLength(2);
    expect(models[0]).toMatchObject({ providerId: "p1", configured: false, synthetic: false });
    expect(models[1]).toMatchObject({
      providerId: "p2",
      protocol: "anthropic",
      modelId: "claude-x",
      configured: true,
      synthetic: false,
    });
    expect(models[1]!.maxOutputTokens).toBe(16_000);

    const selectionView = buildModelSelectionView(models, "p2", 7);
    expect(selectionView.preferredSelection).toEqual({
      providerId: "p2",
      modelId: "claude-x",
      options: { reasoningLevel: "disabled" },
    });
    expect(selectionView.providers[1]!.config.api?.type).toBe("anthropic-messages");
    expect(selectionView.providers[1]!.config.api?.baseUrl).toBe("https://api.anthropic.com");

    const settingsViewResult = buildProviderSettingsView(models, 7);
    const p1 = settingsViewResult.providers.find((item) => item.providerId === "p1")!;
    const p2 = settingsViewResult.providers.find((item) => item.providerId === "p2")!;
    expect(p1.executable).toBe(true);
    expect(p2.executable).toBe(true);
    expect(
      (p2.effectiveConfig.access as { apiKey?: string } | undefined)?.apiKey,
    ).toBe(MASKED_API_KEY);
    expect("apiKey" in (p2.personalConfig?.access ?? {})).toBe(false);
    expect(p2.templateId).toBe("witcode-anthropic");
  });

  it("falls back to the first provider when active_provider does not match", () => {
    const rust = settingsView({
      active_provider: "missing",
      providers: [provider()],
    });
    const models = buildProviderModels(rust);
    const view = buildModelSelectionView(models, rust.active_provider, 1);
    expect(view.preferredSelection?.providerId).toBe("p1");
  });

  it("reports effective selection issues like the real provider registry", () => {
    const models = buildProviderModels(settingsView({ providers: [provider()] }));

    const missingReasoning = buildModelSelectionView(models, "p1", 1, {
      selection: { providerId: "p1", modelId: "gpt-x" },
    });
    expect(missingReasoning.effectiveSelection).toEqual({
      providerId: "p1",
      modelId: "gpt-x",
    });
    expect(missingReasoning.selectionIssue).toBe("reasoning-level-missing");

    const badReasoning = buildModelSelectionView(models, "p1", 1, {
      selection: { providerId: "p1", modelId: "gpt-x", options: { reasoningLevel: "high" } },
    });
    expect(badReasoning.selectionIssue).toBe("reasoning-level-not-supported");
    expect(badReasoning.effectiveSelection).toEqual({ providerId: "p1", modelId: "gpt-x" });

    const valid = buildModelSelectionView(models, "p1", 1, {
      selection: { providerId: "p1", modelId: "gpt-x", options: { reasoningLevel: "disabled" } },
    });
    expect(valid.selectionIssue).toBeUndefined();
    expect(valid.effectiveSelection).toEqual({
      providerId: "p1",
      modelId: "gpt-x",
      options: { reasoningLevel: "disabled" },
    });

    const missingProvider = buildModelSelectionView(models, "p1", 1, {
      selection: { providerId: "nope", modelId: "gpt-x" },
    });
    expect(missingProvider).toMatchObject({
      effectiveSelection: null,
      selectionIssue: "provider-not-found",
    });

    const nullSelection = buildModelSelectionView(models, "p1", 1, { selection: null });
    expect(nullSelection).toMatchObject({
      effectiveSelection: null,
      selectionIssue: "selection-missing",
    });
  });
});

describe("session / task / project mapping", () => {
  it("normalizes Rust session summaries and parses RFC3339 timestamps into milliseconds", () => {
    const parsed = normalizeRustSessionSummary(
      {
        id: "sess_1",
        title: "  Hello  ",
        workspace: "/ws",
        createdAt: "2026-01-01T00:00:00.000Z",
        updatedAt: "2026-01-02T00:00:00.000Z",
        status: "active",
        lastSeq: 4,
        running: true,
      },
      NOW,
    );
    expect(parsed).toMatchObject({
      id: "sess_1",
      title: "Hello",
      workspace: "/ws",
      lastSeq: 4,
      running: true,
    });
    expect(normalizeRustSessionSummary(null, NOW)).toBeNull();
    expect(normalizeRustSessionSummary({ id: "" }, NOW)).toBeNull();

    expect(parseTimestampMs("2026-01-01T00:00:00.000Z", NOW)).toBe(Date.UTC(2026, 0, 1));
    expect(parseTimestampMs(1234, NOW)).toBe(1234);
    expect(parseTimestampMs("bad", NOW)).toBe(NOW);
  });

  it("builds ZCodeTaskMeta with numeric timestamps, default mode and running status", () => {
    const meta = buildTaskMeta(session({ running: true }), {
      activeProvider: "p1",
      workspacePath: "/ws",
      nowMs: NOW,
    });
    expect(meta.taskId).toBe("s1");
    expect(meta.title).toBe("Alpha Task");
    expect(meta.createdAt).toBe(Date.UTC(2026, 0, 1));
    expect(meta.updatedAt).toBe(Date.UTC(2026, 0, 2));
    expect(typeof meta.createdAt).toBe("number");
    expect(meta.mode).toBe("default");
    expect(meta.status).toBe("running");
    expect(meta.workspacePath).toBe("/workspace/project");
    expect("provider" in meta).toBe(false);

    const overrideMeta = buildTaskMeta(session(), {
      activeProvider: "glm",
      workspacePath: "/ws",
      nowMs: NOW,
      overrides: { title: "Manual", titleOverridden: true, unreadAt: 55 },
    });
    expect(overrideMeta.title).toBe("Manual");
    expect(overrideMeta.titleOverridden).toBe(true);
    expect(overrideMeta.unreadAt).toBe(55);
    expect(overrideMeta.provider).toBe("glm");
  });

  it("filters empty draft sessions but keeps them addressable via getTaskMeta building", () => {
    expect(isEmptyDraftSession(session({ lastSeq: 0, title: "新会话" }))).toBe(true);
    expect(isEmptyDraftSession(session({ lastSeq: 1, title: "新会话", running: false }))).toBe(true);
    expect(isEmptyDraftSession(session({ lastSeq: 2, title: "新会话", running: false }))).toBe(true);
    expect(isEmptyDraftSession(session({ lastSeq: 2, title: "Hello", running: false }))).toBe(false);
    expect(isEmptyDraftSession(session({ lastSeq: 2, title: "新会话", running: true }))).toBe(false);
  });

  it("builds a single-project tree, hides drafts/deleted and supports overrides", () => {
    const sessions = [
      session({ id: "draft", title: "新会话", lastSeq: 1 }),
      session({ id: "s1", title: "Alpha" }),
      session({ id: "s2", title: "Beta", running: true }),
      session({ id: "gone", title: "Gone" }),
    ];
    const overrides = new Map([
      ["s1", { title: "Renamed", titleOverridden: true, pinned: true }],
      ["gone", { deleted: true, deletedAt: 1 }],
    ]);
    const tree = buildProjectTree({
      workspacePath: "/ws/project",
      sessions,
      overrides,
      activeProvider: "p1",
      nowMs: NOW,
      includeDeletedTasks: true,
    });

    expect(tree.projects).toHaveLength(1);
    const project = tree.projects[0]!;
    expect(project.id).toBe(projectIdForWorkspace("/ws/project"));
    expect(project.name).toBe("project");
    expect(project.hostId).toBe("local");
    expect(project.roots).toEqual([
      { rootPath: "/ws/project", position: 0, isPrimary: true },
    ]);
    expect(project.createdAt).toBe(NOW);

    expect(tree.tasks.map((task) => task.taskId)).toEqual(["s1", "s2"]);
    const renamed = tree.tasks[0]!;
    expect(renamed.title).toBe("Renamed");
    expect(renamed.pinned).toBe(true);
    expect(renamed.archived).toBe(false);
    expect(renamed.projectId).toBe(project.id);
    expect(renamed.hostId).toBe("local");
    expect(tree.tasks[1]!.status).toBe("running");
    expect(tree.deletedTasks).toEqual([
      { workspacePath: "/workspace/project", taskId: "gone", hostId: "local" },
    ]);
  });

  it("derives stable project ids and names", () => {
    expect(projectIdForWorkspace("/a/b")).toBe(projectIdForWorkspace("/a/b"));
    expect(projectIdForWorkspace("/a/b")).not.toBe(projectIdForWorkspace("/a/c"));
    expect(projectIdForWorkspace("/a/b")).toMatch(/^witcode-[0-9a-f]{16}$/);
    expect(projectNameForWorkspace("C:\\Users\\me\\repo\\")).toBe("repo");
    expect(projectNameForWorkspace("/")).toBe("WitCode");
  });

  it("implements listTaskList filtering, workspace scopes, search, sort and pagination", () => {
    const meta = (
      id: string,
      overrides: Partial<RustSessionSummary> = {},
    ) => {
      const base = session({
        id,
        title: id,
        ...overrides,
        workspace: overrides.workspace ?? "/ws",
      });
      return buildTaskMeta(base, { workspacePath: "/ws", nowMs: NOW });
    };
    const candidates: TaskListCandidate[] = [
      { meta: meta("a", { title: "Alpha", createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-05T00:00:00Z" }), pinned: false, archived: false },
      { meta: meta("b", { title: "alpha two", createdAt: "2026-01-02T00:00:00Z", updatedAt: "2026-01-04T00:00:00Z" }), pinned: true, archived: false },
      { meta: meta("c", { title: "Archived One", createdAt: "2026-01-03T00:00:00Z", updatedAt: "2026-01-03T00:00:00Z" }), pinned: false, archived: true },
      { meta: meta("d", { title: "Pinned Archived", workspace: "/other", createdAt: "2026-01-04T00:00:00Z", updatedAt: "2026-01-02T00:00:00Z" }), pinned: true, archived: true },
      { meta: meta("e", { title: "Echo", createdAt: "2026-01-05T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z" }), pinned: false, archived: false },
    ];
    const scopes = [{ workspacePath: "/ws" }];

    const active = queryTaskList(candidates, {
      kind: "timeline",
      workspaceScopes: scopes,
      sortBy: "updated",
    });
    expect(active.items.map((item) => item.taskId)).toEqual(["a", "e"]);
    expect(active.total).toBe(2);
    expect(active.hasMore).toBe(false);

    const pinned = queryTaskList(candidates, {
      kind: "pinned",
      workspaceScopes: "host",
      sortBy: "created",
    });
    expect(pinned.items.map((item) => item.taskId)).toEqual(["b"]);
    expect(pinned.total).toBe(1);

    const archived = queryTaskList(candidates, {
      kind: "archived",
      workspaceScopes: "host",
      sortBy: "updated",
    });
    expect(archived.items.map((item) => item.taskId)).toEqual(["c", "d"]);

    const allHost = queryTaskList(candidates, {
      kind: "all",
      workspaceScopes: "host",
      sortBy: "created",
    });
    expect(allHost.items.map((item) => item.taskId)).toEqual(["e", "d", "c", "b", "a"]);

    const search = queryTaskList(candidates, {
      kind: "all",
      workspaceScopes: scopes,
      sortBy: "updated",
      search: "  ALPHA ",
    });
    expect(search.items.map((item) => item.taskId)).toEqual(["a", "b"]);

    const paginated = queryTaskList(candidates, {
      kind: "all",
      workspaceScopes: "host",
      sortBy: "created",
      limit: 2,
    });
    expect(paginated.items.map((item) => item.taskId)).toEqual(["e", "d"]);
    expect(paginated.total).toBe(5);
    expect(paginated.hasMore).toBe(true);

    expect(
      queryTaskList(candidates, {
        kind: "all",
        workspaceScopes: [],
        sortBy: "created",
      }),
    ).toEqual({ items: [], total: 0, hasMore: false });

    expect(
      queryTaskList(candidates, {
        kind: "all",
        workspaceScopes: [{ workspacePath: "/ws", workspaceIdentity: "remote:ws" }],
        sortBy: "created",
      }).items,
    ).toEqual([]);

    const taskIds = queryTaskList(candidates, {
      kind: "all",
      workspaceScopes: "host",
      sortBy: "created",
      taskIds: ["a", "d"],
    });
    expect(taskIds.items.map((item) => item.taskId)).toEqual(["d", "a"]);

    expect(
      queryTaskList(candidates, {
        kind: "all",
        workspaceScopes: "host",
        sortBy: "created",
        taskIds: [],
      }),
    ).toEqual({ items: [], total: 0, hasMore: false });
  });
});
