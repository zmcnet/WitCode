import type {
  BroadcastClaimAcquireResult,
  BroadcastClaimLease,
  BroadcastMessage,
  IServiceAccessor,
} from "@zcode/services";
import type {
  OAuthAccountAvailability,
  OAuthSessionState,
} from "@zcode/shared";
import { createEventEmitter } from "../shared/events.js";
import { getDefaultStorage, type StorageLike } from "../shared/storage.js";
import {
  createTauriInvoke,
  formatInvokeError,
  type InvokeFn,
} from "../shared/tauri.js";
import { createProviderRegistry } from "./providerRegistry.js";
import {
  buildVirtualProject,
  projectIdForWorkspace,
} from "./mapping.js";
import {
  normalizeFileEntries,
  normalizeFileStat,
  normalizeSystemInfo,
  normalizeTextSlice,
} from "./rust.js";
import { createSettingsStore, type SettingsStore } from "./settingsStore.js";
import { createFallbackService, createUnavailableService, looseHandlers } from "./stubs.js";
import {
  createTaskStore,
  type WindowEventTargetLike,
} from "./taskStore.js";
import { ensureWorkspaceDirectory } from "./workspace.js";

export interface CreateWitCodeAccessorOptions {
  invoke?: InvokeFn;
  storage?: StorageLike | null;
  now?: () => number;
  randomId?: () => string;
  windowTarget?: WindowEventTargetLike | null;
  autoRefresh?: boolean;
  refreshIntervalMs?: number;
  setIntervalFn?: (callback: () => void, ms: number) => unknown;
  clearIntervalFn?: (handle: unknown) => void;
  workspacePath?: string;
  createAgentService?: (options: {
    workspacePath: string;
  }) => IServiceAccessor["zcodeAgentService"];
  /** 测试注入：直接提供 agent service（优先于 createAgentService）。 */
  agentService?: IServiceAccessor["zcodeAgentService"];
}

export interface WitCodeAccessorHandle {
  services: IServiceAccessor;
  dispose(): void;
  getWorkspacePath(): string;
  refreshSessions(): Promise<unknown>;
}

/**
 * `ui/app/services/witcodeSettings.ts` 复用的 accessor 内部能力：
 * 共享同一个 Rust settings 缓存与 provider registry，避免另起一套状态导致陈旧。
 */
export interface WitCodeAccessorInternals {
  readonly invoke: InvokeFn;
  readonly settingsStore: SettingsStore;
  /** 刷新 Rust settings 视图缓存并通知 ZCode provider/model 订阅者。 */
  refreshProviderViews(reason: string): Promise<void>;
}

const internalsByServices = new WeakMap<IServiceAccessor, WitCodeAccessorInternals>();

export function getWitCodeAccessorInternals(
  services: IServiceAccessor,
): WitCodeAccessorInternals | null {
  return internalsByServices.get(services) ?? null;
}

function defaultRandomId(): string {
  try {
    const cryptoObj = globalThis.crypto as { randomUUID?: () => string } | undefined;
    if (cryptoObj?.randomUUID) return cryptoObj.randomUUID();
  } catch {
    // ignore
  }
  return `id-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function createEmptyGitSummary(workspacePath: string) {
  return {
    workspacePath,
    repoRoot: workspacePath,
    workspaceInRepoPath: ".",
    autoRefreshWatchPaths: [],
    branchName: null,
    trackingBranchName: null,
    headRefType: "branch" as const,
    ahead: 0,
    behind: 0,
    isDirty: false,
    isGitAvailable: false,
    isRepository: false,
  };
}

export function createWitCodeAccessor(
  options: CreateWitCodeAccessorOptions,
): WitCodeAccessorHandle {
  const invoke = createTauriInvoke(options.invoke);
  const storage =
    "storage" in options ? (options.storage ?? null) : getDefaultStorage();
  const now = options.now ?? (() => Date.now());
  const randomId = options.randomId ?? defaultRandomId;
  const windowTarget =
    "windowTarget" in options
      ? (options.windowTarget ?? null)
      : typeof window !== "undefined"
        ? (window as unknown as WindowEventTargetLike)
        : null;

  const settingsStore = createSettingsStore({
    invoke,
    storage,
    now,
    workspacePath: options.workspacePath?.trim() ?? "",
  });
  const providerRegistry = createProviderRegistry({
    invoke,
    settingsStore,
    randomId,
  });

  // ---- fileService ----

  async function ensureWorkspacePath(): Promise<string> {
    const ensured = await ensureWorkspaceDirectory(invoke);
    settingsStore.setWorkspacePath(ensured.path);
    return ensured.path;
  }

  const fileService = createFallbackService<IServiceAccessor["fileService"]>(
    "fileService",
    {
      ensureConversationWorkspace: async () => {
        const ensured = await ensureWorkspaceDirectory(invoke);
        settingsStore.setWorkspacePath(ensured.path);
        return {
          path: ensured.path,
          created: ensured.created,
          workspacePurpose: "conversation" as const,
        };
      },
      createDefaultWorkspace: async () => {
        const path = await ensureWorkspacePath();
        return { path };
      },
      readdir: async (params: { path: string; includeHidden?: boolean }) => {
        const raw = await invoke<unknown>("zcode_fs_readdir", {
          path: params.path,
          ...(params.includeHidden !== undefined
            ? { includeHidden: params.includeHidden }
            : {}),
        });
        return normalizeFileEntries(raw, params.path);
      },
      stat: async (params: { path: string }) => {
        const raw = await invoke<unknown>("zcode_fs_stat", {
          path: params.path,
        });
        const stat = normalizeFileStat(raw, params.path);
        if (!stat) {
          throw new Error(
            `WitCode 后端 zcode_fs_stat 返回了无效的文件状态：${params.path}`,
          );
        }
        return stat;
      },
      checkFilesExist: async (params: { paths: string[] }) => {
        const results: Array<{ path: string; exists: boolean }> = [];
        for (const path of params.paths) {
          try {
            const raw = await invoke<unknown>("zcode_fs_stat", { path });
            const stat = normalizeFileStat(raw, path);
            results.push({ path, exists: stat !== null });
          } catch {
            results.push({ path, exists: false });
          }
        }
        return results;
      },
      resolvePath: async (params: { path: string }) => params.path,
      readTextFile: async (params: {
        path: string;
        offset?: number;
        length?: number;
      }) => {
        const raw = await invoke<unknown>("zcode_fs_read_text", {
          path: params.path,
          ...(params.offset !== undefined ? { offset: params.offset } : {}),
          ...(params.length !== undefined ? { length: params.length } : {}),
        });
        return normalizeTextSlice(raw, params);
      },
      searchWorkspaceFiles: async () => [],
      listWorkspaceFilesLength: async () => 0,
      listWorkspaceFilesRange: async () => "",
    },
  );

  // ---- taskStore ----

  const taskStore = createTaskStore({
    invoke,
    settingsStore,
    now,
    windowTarget,
    autoRefresh: options.autoRefresh,
    refreshIntervalMs: options.refreshIntervalMs,
    setIntervalFn: options.setIntervalFn,
    clearIntervalFn: options.clearIntervalFn,
    ensureWorkspacePath,
  });

  // ---- projectService ----

  const projectService = createFallbackService<
    NonNullable<IServiceAccessor["projectService"]>
  >("projectService", {
    readTree: async (params?: {
      includeDeleted?: boolean;
      includeDeletedTasks?: boolean;
      hostId?: string;
    }) => taskStore.readProjectTree(params),
    readProjects: async (params?: {
      includeDeleted?: boolean;
      hostId?: string;
    }) => {
      const tree = await taskStore.readProjectTree({
        includeDeletedTasks: params?.includeDeleted,
        hostId: params?.hostId,
      });
      return tree.projects;
    },
    readDirectory: async (params?: {
      hostId?: string;
      path?: string;
      includeHidden?: boolean;
    }) => {
      let path = params?.path?.trim() ?? "";
      if (!path) {
        path = settingsStore.getWorkspacePath();
      }
      if (!path) {
        path = await ensureWorkspacePath();
      }
      const entries = await fileService.readdir({
        path,
        ...(params?.includeHidden !== undefined
          ? { includeHidden: params.includeHidden }
          : {}),
      });
      return { path, entries };
    },
    prepareSession: async () => taskStore.prepareProjectSession(),
    saveProject: async (input) => {
      const roots = (input.roots ?? [])
        .map((root) => root.trim())
        .filter((root) => root.length > 0);
      const chosen = (input.primaryRoot?.trim() || roots[0] || "").trim();
      if (!chosen) {
        throw new Error("保存项目失败：缺少项目根目录路径");
      }
      settingsStore.setWorkspacePath(chosen);
      taskStore.notifyWorkspaceChanged();
      return buildVirtualProject({
        workspacePath: chosen,
        nowMs: now(),
        ...(input.name ?? input.defaultName
          ? { name: input.name ?? input.defaultName }
          : {}),
        ...(input.id?.trim() ? { id: input.id.trim() } : {}),
        ...(input.pinned !== undefined ? { pinned: input.pinned } : {}),
      });
    },
    resolveSessionDirectories: async (task) => {
      let workspacePath = task.workspacePath?.trim() ?? "";
      if (!workspacePath) workspacePath = settingsStore.getWorkspacePath();
      if (!workspacePath) {
        workspacePath = (await taskStore.prepareProjectSession()).workspacePath;
      }
      return {
        workspacePath,
        additionalDirectories: [],
        projectId: projectIdForWorkspace(workspacePath),
      };
    },
    reorderProjects: async () => {},
    deleteProject: async () => {
      throw new Error(
        "projectService.deleteProject 尚未接入 WitCode 后端：当前仅支持单个工作区项目",
      );
    },
    restoreProject: async () => {
      throw new Error(
        "projectService.restoreProject 尚未接入 WitCode 后端：当前仅支持单个工作区项目",
      );
    },
    moveTask: async () => {
      throw new Error(
        "projectService.moveTask 尚未接入 WitCode 后端：当前仅支持单个工作区项目",
      );
    },
    measureProjectData: async () => {
      throw new Error("projectService.measureProjectData 尚未接入 WitCode 后端");
    },
    deleteProjectData: async () => {
      throw new Error("projectService.deleteProjectData 尚未接入 WitCode 后端");
    },
  });

  // ---- systemService ----

  const systemService = createFallbackService<IServiceAccessor["systemService"]>(
    "systemService",
    {
      info: async () => normalizeSystemInfo(await invoke("zcode_system_info")),
      listIntegratedTerminalShells: async () => [],
      probeIntranet: async () => {
        throw new Error("systemService.probeIntranet 尚未接入 WitCode 桌面后端");
      },
    },
  );

  // ---- credentialService ----

  const credentialService = createFallbackService<
    IServiceAccessor["credentialService"]
  >("credentialService", {
    inspectStore: async () => ({ status: "healthy" as const }),
    recoverStore: async () => {
      throw new Error("凭据存储状态正常，无需恢复");
    },
    load: async () => null,
    save: async () => {
      throw new Error(
        "WitCode 凭据写入需通过供应商设置或后端 secrets_* 命令完成（不写入 ZCode 本地凭据容器）",
      );
    },
    delete: async () => {
      throw new Error(
        "WitCode 凭据删除需通过供应商设置或前端 secrets_clear_api_key 完成",
      );
    },
  });

  // ---- broadcastService ----

  // 广播消息只用于未来多窗口同步；当前桌面单窗口下 onMessage 订阅安全，
  // send 仅 resolve 不回环，避免触发本窗口的广播监听器。
  const broadcastEmitter = createEventEmitter<BroadcastMessage>();
  const broadcastClaims = new Map<
    string,
    { token: string; committed: boolean }
  >();
  const broadcastLeases = new Map<string, string>();
  const broadcastService = createFallbackService<
    IServiceAccessor["broadcastService"]
  >("broadcastService", {
    onMessage: broadcastEmitter.event,
    send: async (_message: BroadcastMessage) => {
      // 单窗口桌面端没有其它渲染进程需要接收广播；与真实 BroadcastHub 一样不回环给发送窗口。
      // 保持 resolve，不伪造跨窗口派发。
    },
    acquireClaim: async (key: string): Promise<BroadcastClaimAcquireResult> => {
      if (broadcastClaims.has(key)) {
        return { status: "busy", retryAfterMs: 1000 };
      }
      const token = randomId();
      broadcastClaims.set(key, { token, committed: false });
      broadcastLeases.set(token, key);
      return { status: "acquired", lease: { key, token } };
    },
    commitClaim: async (lease: BroadcastClaimLease) => {
      const claim = broadcastClaims.get(lease.key);
      if (claim && claim.token === lease.token) {
        claim.committed = true;
        broadcastLeases.delete(lease.token);
      }
    },
    releaseClaim: async (lease: BroadcastClaimLease) => {
      const claim = broadcastClaims.get(lease.key);
      if (claim && !claim.committed && claim.token === lease.token) {
        broadcastClaims.delete(lease.key);
        broadcastLeases.delete(lease.token);
      }
    },
    tryClaim: async (key: string) => {
      if (broadcastClaims.has(key)) return false;
      broadcastClaims.set(key, { token: randomId(), committed: true });
      return true;
    },
  });

  // ---- zcodeSessionService ----

  const zcodeSessionService = createFallbackService<
    IServiceAccessor["zcodeSessionService"]
  >("zcodeSessionService", {
    initializeWorkspace: async (params) => ({
      available: true,
      workspaceKey:
        params.workspaceIdentity?.trim() ||
        params.workspacePath?.trim() ||
        settingsStore.getWorkspacePath(),
      protocolName: "witcode-v4",
    }),
    getWorkspaceRuntimeIdentity: async (params) => {
      const workspaceKey =
        params.workspaceIdentity?.trim() ||
        params.workspacePath?.trim() ||
        settingsStore.getWorkspacePath();
      return {
        generation: 1,
        identity: workspaceKey,
        workspaceKey,
      };
    },
    readWorkspacePresentation: async (params) => {
      const workspacePath =
        params.workspacePath?.trim() || settingsStore.getWorkspacePath();
      if (!workspacePath) {
        throw new Error(
          "zcodeSessionService.readWorkspacePresentation 需要非空的 workspacePath",
        );
      }
      const identity = params.workspaceIdentity?.trim();
      const workspaceKey = identity || workspacePath;
      return {
        workspace: {
          workspacePath,
          workspaceKey,
          ...(identity ? { workspaceIdentity: identity } : {}),
          ...(params.remoteSessionId?.trim()
            ? { remoteSessionId: params.remoteSessionId.trim() }
            : {}),
        },
        mode: "build" as const,
        slashCommands: [],
      };
    },
    createSession: async () => {
      throw new Error(
        "zcodeSessionService.createSession 未启用：聊天会话由 WitCode v4 Agent 服务负责",
      );
    },
    resumeSession: async () => {
      throw new Error(
        "zcodeSessionService.resumeSession 未启用：聊天会话由 WitCode v4 Agent 服务负责",
      );
    },
    readSession: async () => {
      throw new Error("sessionNotFound");
    },
    listSessions: async () => [],
    readSessionMessages: async () => [],
    readSessionEvents: async () => [],
    promoteDeferredDraftSession: async () => {},
    closeSession: async () => {},
    closeDeferredDraftSession: async () => false,
    setModel: async () => {
      throw new Error("zcodeSessionService.setModel 未启用");
    },
    setThoughtLevel: async () => {
      throw new Error("zcodeSessionService.setThoughtLevel 未启用");
    },
    setMode: async () => {
      throw new Error("zcodeSessionService.setMode 未启用");
    },
    respondProviderRuntimeHeaders: async () => {},
  });

  // ---- oauthService ----

  const oauthEmitter = createEventEmitter<OAuthSessionState>();
  const emptyOAuthAvailability = (): OAuthAccountAvailability => ({
    loginProvider: null,
    userId: null,
    sessionRevision: null,
    families: [],
  });
  const oauthUnavailable = async (): Promise<never> => {
    throw new Error(
      "WitCode 暂未接入 ZCode 账号 OAuth 登录：请在设置页配置模型供应商（Base URL、模型与 API Key）",
    );
  };
  const oauthService = createFallbackService<IServiceAccessor["oauthService"]>(
    "oauthService",
    {
      onDidChangeSession: oauthEmitter.event,
      getProviders: async () => [],
      getActiveProvider: async () => null,
      getAccountAvailability: async () => emptyOAuthAvailability(),
      getWebsiteSession: async () => null,
      refreshAccountProfile: async () => emptyOAuthAvailability(),
      restoreCachedSession: async () => null,
      restoreCachedSessionState: async () => ({ status: "signed-out" as const }),
      restoreSession: async () => null,
      startOAuth: oauthUnavailable,
      startOAuthWithPolling: oauthUnavailable,
      pollPendingOAuth: async () => null,
      handleCallback: async () => null,
      refreshToken: async () => {},
      logout: async () => {},
      logoutAll: async () => {},
      cancelPending: async () => {},
    },
  );

  // ---- usage / coding plan / bots ----

  const usageStatsService = createFallbackService<
    IServiceAccessor["usageStatsService"]
  >("usageStatsService", {
    getEntitlementSnapshot: async () => ({
      generatedAt: now(),
      authenticated: false,
      unavailableReason: "not_authenticated" as const,
      provider: null,
      remaining: null,
      subscription: null,
      quota: null,
    }),
  });

  const codingPlanSubscriptionService = createFallbackService<
    IServiceAccessor["codingPlanSubscriptionService"]
  >("codingPlanSubscriptionService", {
    getDynamicWorkflowClientConfig: async () => ({
      mode: "disabled" as const,
      enabled: false,
      source: "default" as const,
      offeredMode: "disabled" as const,
    }),
    getOffPeakClientConfig: async () => ({
      enabled: false,
      modelSelectionView: await providerRegistry.modelSelectionService.getView(),
    }),
    getStartPlanPreview: async () => null,
    getForceUpdateConfig: async () => null,
    getRequestVerificationConfig: async () => null,
    getBillingDiscount: async () => undefined,
  });

  const botsService = createFallbackService<IServiceAccessor["botsService"]>(
    "botsService",
    {
      syncAppRuntimePreferences: async () => {},
      getStatus: async () => ({
        botsCount: 0,
        enabledBotsCount: 0,
        contextsCount: 0,
        botRuntime: [],
      }),
    },
  );

  // ---- gitService ----

  const gitService = createFallbackService<IServiceAccessor["gitService"]>(
    "gitService",
    looseHandlers<IServiceAccessor["gitService"]>({
      getRepositorySummary: async (params: { workspacePath: string }) =>
        createEmptyGitSummary(params.workspacePath),
      getWorkspaceRepositoryInfo: async () => ({ repositories: [] }),
      getLocalBranches: async () => ({ branches: [], currentBranch: null }),
      getChanges: async () => [],
      getIgnoredPaths: async () => [],
      getDiff: async () => ({ sections: [], files: [] }),
      getBranchComparison: async () => ({
        baseRef: null,
        headRef: null,
        comparisonLabel: null,
        changes: [],
      }),
      getIdentity: async () => ({
        userName: null,
        userEmail: null,
        nameSource: null,
        emailSource: null,
        scopeLabel: null,
      }),
      refresh: async () => ({ ok: true }),
    }),
  );

  // ---- zcodeAgentService (D2 实现) ----

  const initialWorkspacePath = settingsStore.getWorkspacePath();
  let zcodeAgentService: IServiceAccessor["zcodeAgentService"];
  if (options.agentService) {
    zcodeAgentService = options.agentService;
  } else if (options.createAgentService) {
    zcodeAgentService = options.createAgentService({
      workspacePath: initialWorkspacePath,
    });
  } else {
    throw new Error("缺少 zcodeAgentService 工厂：请提供 createAgentService 或 agentService");
  }

  // ---- 其余最小服务（沿用 Web home-only 的安全空结果；避免首屏后台初始化崩溃） ----

  // WitCode 暂不支持持久化任务分组；但会话创建/列表会登记分组，
  // 返回合法空结构并忽略登记，避免持久 toast 报错；真正的分组写入明确拒绝。
  const taskGroupService = createFallbackService<
    NonNullable<IServiceAccessor["taskGroupService"]>
  >("taskGroupService", {
    read: async () => ({ groups: [], members: [], order: [] }),
    admit: async () => {},
    save: async () => {
      throw new Error("WitCode 暂不支持任务分组");
    },
    move: async () => {
      throw new Error("WitCode 暂不支持任务分组");
    },
    ungroup: async () => {
      throw new Error("WitCode 暂不支持任务分组");
    },
  });

  // WitCode 不迁移外部 Agent 配置：首启检测返回合法空发现，让 ZCode 走
  // “discovery empty → markFirstRunPromptHandled” 路径，不弹迁移向导。
  const settingsSyncService = createFallbackService<
    IServiceAccessor["settingsSyncService"]
  >("settingsSyncService", {
    detect: async () => ({ agents: [] }),
    getFirstRunPromptState: async () => ({ handled: false }),
    markFirstRunPromptHandled: async () => {},
    getClaudeAgentsFileMigrationStatus: async () => ({
      sourcePath: "",
      targetPath: "",
      sourceExists: false,
      targetExists: false,
      supported: false,
      unavailableReason: "missingSource" as const,
    }),
    copyClaudeAgentsFileToZcodeAgentsFile: async () => {
      throw new Error("WitCode 暂不支持迁移外部 Agent 配置文件");
    },
    importSelected: async () => {
      throw new Error("WitCode 暂不支持从外部 Agent 导入设置");
    },
  });

  const promptAttachmentTransferService = createFallbackService<
    IServiceAccessor["promptAttachmentTransferService"]
  >("promptAttachmentTransferService", {
    stage: async () => {
      throw new Error(
        "promptAttachmentTransferService.stage 尚未接入 WitCode 桌面后端",
      );
    },
    adopt: async () => {},
    cancel: async () => {},
    cleanup: async () => {},
  });

  const fileWatcherService = createFallbackService<
    IServiceAccessor["fileWatcherService"]
  >("fileWatcherService", {
    watch: async () => ({ id: randomId() }),
    unwatch: async () => {},
    disposeAll: () => {},
  });

  const clientConfigService = createFallbackService<
    IServiceAccessor["clientConfigService"]
  >("clientConfigService", {
    getSnapshot: async () => ({
      pluginStoreOrder: null,
      zsrcUrl: null,
      uiPluginRecommendations: [],
      draftModelMigration: null,
    }),
  });

  const clientScenesService = createFallbackService<
    IServiceAccessor["clientScenesService"]
  >("clientScenesService", {
    list: async () => ({ code: 0, msg: "", data: [] }),
  });

  const skillsService = createFallbackService<IServiceAccessor["skillsService"]>(
    "skillsService",
    {
      list: async () => ({
        skills: [],
        capability: { userScopeAvailable: false, userScopeReason: "desktop_only" },
        diagnostics: [],
      }),
      buildPromptContext: async ({ prompt }: { prompt: string }) => ({
        prompt,
        activatedSkillNames: [],
      }),
    },
  );

  const pluginsService = createFallbackService<
    IServiceAccessor["pluginsService"]
  >("pluginsService", {
    getOverview: async () => ({
      marketplaces: [],
      availablePlugins: [],
      installedPlugins: [],
      capability: { supported: false },
    }),
  });

  const subagentsService = createFallbackService<
    IServiceAccessor["subagentsService"]
  >("subagentsService", {
    list: async () => ({
      agents: [],
      userAgents: [],
      pluginAgents: [],
      capability: { userScopeAvailable: false, userScopeReason: "desktop_only" as const },
    }),
  });

  const commandsService = createFallbackService<
    IServiceAccessor["commandsService"]
  >("commandsService", {
    list: async () => ({
      commands: [],
      userCommands: [],
      pluginCommands: [],
      capability: { userScopeAvailable: false, userScopeReason: "desktop_only" },
    }),
    setCommandEnabled: async () => undefined,
  });

  const hooksService = createFallbackService<IServiceAccessor["hooksService"]>(
    "hooksService",
    {
      loadHooks: async () => ({ hooks: [], hooksEnabled: false }),
      saveHooks: async () => undefined,
    },
  );

  const memoryService = createFallbackService<
    IServiceAccessor["memoryService"]
  >("memoryService", {
    loadMemory: async () => ({ memory: null }),
    listProjectMemories: async () => [],
  });

  const outputStyleService = createFallbackService<
    IServiceAccessor["outputStyleService"]
  >("outputStyleService", {
    listStyles: async () => ({ styles: [] }),
    getUserStylesDirectory: async () => ({ path: "" }),
  });

  const services: IServiceAccessor = {
    fileService,
    gitService,
    gitCheckpointService: createUnavailableService<
      IServiceAccessor["gitCheckpointService"]
    >("gitCheckpointService"),
    systemService,
    terminalService: createUnavailableService<IServiceAccessor["terminalService"]>(
      "terminalService",
    ),
    settingService: settingsStore.service,
    credentialService,
    broadcastService,
    zcodeTaskService: taskStore.zcodeTaskService,
    zcodeAgentService,
    zcodeSessionService,
    conversationShareService: createUnavailableService<
      IServiceAccessor["conversationShareService"]
    >("conversationShareService"),
    botsService,
    fileWatcherService,
    oauthService,
    providerSettingsService: providerRegistry.providerSettingsService,
    modelSelectionService: providerRegistry.modelSelectionService,
    taskGroupService,
    sourceServerWorkspaceService: createUnavailableService<
      IServiceAccessor["sourceServerWorkspaceService"]
    >("sourceServerWorkspaceService"),
    usageStatsService,
    codingPlanSubscriptionService,
    clientConfigService,
    clientScenesService,
    offPeakTaskService: createUnavailableService<
      IServiceAccessor["offPeakTaskService"]
    >("offPeakTaskService"),
    highspeedCardService: createUnavailableService<
      IServiceAccessor["highspeedCardService"]
    >("highspeedCardService"),
    skillsService,
    skillSyncService: createUnavailableService<
      IServiceAccessor["skillSyncService"]
    >("skillSyncService"),
    mcpSyncService: createUnavailableService<IServiceAccessor["mcpSyncService"]>(
      "mcpSyncService",
    ),
    pluginSyncService: createUnavailableService<
      IServiceAccessor["pluginSyncService"]
    >("pluginSyncService"),
    userConfigSyncService: createUnavailableService<
      IServiceAccessor["userConfigSyncService"]
    >("userConfigSyncService"),
    pluginsService,
    pluginManagementService: createUnavailableService<
      IServiceAccessor["pluginManagementService"]
    >("pluginManagementService"),
    subagentsService,
    commandsService,
    hooksService,
    memoryService,
    outputStyleService,
    promptAttachmentTransferService,
    feedbackService: createUnavailableService<
      IServiceAccessor["feedbackService"]
    >("feedbackService"),
    settingsSyncService,
    projectService,
  };

  internalsByServices.set(services, {
    invoke,
    settingsStore,
    refreshProviderViews: async (reason: string) => {
      await providerRegistry.providerSettingsService.refresh(reason);
    },
  });

  let disposed = false;
  return {
    services,
    dispose() {
      if (disposed) return;
      disposed = true;
      // D2：释放 agent 服务持有的 channel 订阅与 Tauri 事件监听，避免泄漏。
      try {
        const agent = zcodeAgentService as unknown as { disposeAll?: () => void };
        if (typeof agent.disposeAll === "function") {
          agent.disposeAll();
        }
      } catch (error) {
        console.error("[witcode] zcodeAgentService 清理失败", error);
      }
      taskStore.dispose();
      oauthEmitter.clear();
      broadcastEmitter.clear();
    },
    getWorkspacePath: () => settingsStore.getWorkspacePath(),
    refreshSessions: () => taskStore.refreshSessions(),
  };
}
