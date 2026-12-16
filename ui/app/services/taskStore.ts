import type { IServiceAccessor } from "@zcode/services";
import type { ProjectDirectories, ProjectTree } from "@zcode/services";
import type {
  TaskRealtimeReason,
  ZCodeError,
  ZCodeTaskMeta,
  ZCodeWorkspaceEvent,
} from "@zcode/shared";
import { createEventEmitter } from "../shared/events.js";
import { formatInvokeError, type InvokeFn } from "../shared/tauri.js";
import {
  buildProjectTree,
  buildTaskMeta,
  isEmptyDraftSession,
  projectIdForWorkspace,
  queryTaskList,
  type TaskListCandidate,
  type TaskOverride,
} from "./mapping.js";
import {
  normalizeRustSessionSummary,
  type RustSessionSummary,
} from "./rust.js";
import type { SettingsStore } from "./settingsStore.js";
import { createFallbackService } from "./stubs.js";

type TaskService = IServiceAccessor["zcodeTaskService"];
type DeletionPreview = Awaited<
  ReturnType<TaskService["previewArchivedTaskDeletion"]>
>;
type DeletionBatchResult = Awaited<
  ReturnType<TaskService["previewArchivedTaskDeletions"]>
>;
type DeletionResult = Awaited<
  ReturnType<TaskService["permanentlyDeleteArchivedTask"]>
>;
type ArchivedDeletionResult = Awaited<
  ReturnType<TaskService["deleteArchivedTasks"]>
>;

export interface WindowEventTargetLike {
  addEventListener(type: string, listener: (...args: any[]) => void): void;
  removeEventListener(type: string, listener: (...args: any[]) => void): void;
}

export interface TaskStoreDeps {
  invoke: InvokeFn;
  settingsStore: SettingsStore;
  now: () => number;
  windowTarget?: WindowEventTargetLike | null;
  autoRefresh?: boolean;
  refreshIntervalMs?: number;
  setIntervalFn?: (callback: () => void, ms: number) => unknown;
  clearIntervalFn?: (handle: unknown) => void;
  /** 当尚未确定工作区时调用（zcode_workspace_ensure）获取并记录目录。 */
  ensureWorkspacePath: () => Promise<string>;
}

export interface TaskStore {
  readonly zcodeTaskService: TaskService;
  refreshSessions(options?: { force?: boolean }): Promise<RustSessionSummary[]>;
  readProjectTree(params?: {
    includeDeletedTasks?: boolean;
    hostId?: string;
  }): Promise<ProjectTree>;
  prepareProjectSession(): Promise<ProjectDirectories>;
  notifyWorkspaceChanged(): void;
  dispose(): void;
}

interface WorkspaceSubscriber {
  scope: { workspacePath: string; workspaceIdentity?: string };
  listener: (event: ZCodeWorkspaceEvent) => void;
}

interface SessionEntry {
  session: RustSessionSummary;
  override: TaskOverride | undefined;
}

export function createTaskStore(deps: TaskStoreDeps): TaskStore {
  const { invoke, settingsStore, now } = deps;
  let sessions: RustSessionSummary[] | null = null;
  let sessionsSignature: string | null = null;
  let sessionsInflight: Promise<RustSessionSummary[]> | null = null;
  const overrides = new Map<string, TaskOverride>();
  const workspaceSubscribers = new Set<WorkspaceSubscriber>();
  const errorEmitter = createEventEmitter<ZCodeError>();

  function normalizeScopedWorkspace(
    workspace: Parameters<TaskService["onDynamicWorkspaceEvent"]>[0],
  ): { workspacePath: string; workspaceIdentity?: string } {
    if (typeof workspace === "string") {
      const workspacePath = workspace.trim() || settingsStore.getWorkspacePath();
      return { workspacePath };
    }
    const workspacePath =
      workspace.workspacePath.trim() || settingsStore.getWorkspacePath();
    const identity = workspace.workspaceIdentity?.trim();
    return identity && identity.length > 0
      ? { workspacePath, workspaceIdentity: identity }
      : { workspacePath };
  }

  function emitWorkspaceEvent(params: {
    taskId?: string;
    reason: TaskRealtimeReason;
    workspacePath?: string;
    taskMeta?: ZCodeTaskMeta;
  }): void {
    for (const subscriber of [...workspaceSubscribers]) {
      const workspacePath =
        params.workspacePath?.trim() ||
        subscriber.scope.workspacePath ||
        settingsStore.getWorkspacePath();
      if (!workspacePath) continue;
      const event = {
        type: "workspace_task_list_changed",
        workspacePath,
        ...(subscriber.scope.workspaceIdentity
          ? { workspaceIdentity: subscriber.scope.workspaceIdentity }
          : {}),
        reason: params.reason,
        ...(params.taskId ? { taskId: params.taskId } : {}),
        ...(params.taskMeta ? { taskMeta: params.taskMeta } : {}),
      } as ZCodeWorkspaceEvent;
      try {
        subscriber.listener(event);
      } catch (error) {
        console.error("[witcode] workspace event listener failed", error);
        errorEmitter.emit({
          code: "workspace_event_listener_failed",
          message: formatInvokeError(error),
          ...(params.taskId ? { taskId: params.taskId } : {}),
        });
      }
    }
  }

  function parseSessionListResponse(raw: unknown): unknown[] {
    if (Array.isArray(raw)) return raw;
    if (raw && typeof raw === "object") {
      const record = raw as { sessions?: unknown; items?: unknown };
      if (Array.isArray(record.sessions)) return record.sessions;
      if (Array.isArray(record.items)) return record.items;
    }
    throw new Error("WitCode 后端 session_list 返回了无效的会话列表（期望数组）");
  }

  async function fetchSessions(): Promise<RustSessionSummary[]> {
    const raw = await invoke<unknown>("session_list");
    const list = parseSessionListResponse(raw);
    const nowMs = now();
    const result: RustSessionSummary[] = [];
    const seen = new Set<string>();
    for (const item of list) {
      const normalized = normalizeRustSessionSummary(item, nowMs);
      if (!normalized || seen.has(normalized.id)) continue;
      seen.add(normalized.id);
      result.push(normalized);
    }
    return result;
  }

  async function refreshSessions(): Promise<RustSessionSummary[]> {
    if (sessionsInflight) return sessionsInflight;
    const run = (async (): Promise<RustSessionSummary[]> => {
      try {
        const list = await fetchSessions();
        const nextSignature = JSON.stringify(list);
        const previousSignature = sessionsSignature;
        sessions = list;
        sessionsSignature = nextSignature;
        if (previousSignature !== null && previousSignature !== nextSignature) {
          emitWorkspaceEvent({
            reason: "task_meta_changed",
            workspacePath: settingsStore.getWorkspacePath() || undefined,
          });
        }
        return list;
      } catch (error) {
        if (sessions) {
          console.warn(
            "[witcode] 读取会话列表失败，使用缓存：",
            formatInvokeError(error),
          );
          return sessions;
        }
        throw new Error(`读取 WitCode 会话列表失败：${formatInvokeError(error)}`);
      }
    })();
    sessionsInflight = run;
    try {
      return await run;
    } finally {
      if (sessionsInflight === run) sessionsInflight = null;
    }
  }

  async function resolveActiveProvider(): Promise<string | null> {
    const cached = settingsStore.getCachedRustView();
    if (cached) return cached.active_provider;
    try {
      const view = await settingsStore.getRustView();
      return view.active_provider;
    } catch {
      return null;
    }
  }

  async function resolveWorkspacePath(): Promise<string> {
    const current = settingsStore.getWorkspacePath();
    if (current) return current;
    const path = await deps.ensureWorkspacePath();
    const normalized = path.trim();
    if (!normalized) {
      throw new Error("无法确定 WitCode 工作区目录（zcode_workspace_ensure 返回空路径）");
    }
    settingsStore.setWorkspacePath(normalized);
    return normalized;
  }

  function buildMeta(
    session: RustSessionSummary,
    activeProvider: string | null,
  ): ZCodeTaskMeta {
    const workspacePath =
      session.workspace.trim() || settingsStore.getWorkspacePath();
    const override = overrides.get(session.id);
    return buildTaskMeta(session, {
      activeProvider,
      workspacePath,
      nowMs: now(),
      overrides: override,
    });
  }

  async function requireSession(taskId: string): Promise<RustSessionSummary> {
    const list = await refreshSessions();
    const session = list.find((item) => item.id === taskId);
    if (!session) {
      throw new Error(`未找到任务：${taskId}`);
    }
    return session;
  }

  function updateOverride(
    taskId: string,
    patch: Partial<TaskOverride>,
  ): TaskOverride {
    const current = overrides.get(taskId) ?? {};
    const next: TaskOverride = { ...current, ...patch };
    for (const key of Object.keys(next) as Array<keyof TaskOverride>) {
      if (next[key] === undefined) {
        delete next[key];
      }
    }
    overrides.set(taskId, next);
    return next;
  }

  async function listVisibleMeta(
    predicate: (entry: SessionEntry) => boolean,
  ): Promise<ZCodeTaskMeta[]> {
    const list = await refreshSessions();
    const activeProvider = await resolveActiveProvider();
    const result: ZCodeTaskMeta[] = [];
    for (const session of list) {
      if (isEmptyDraftSession(session)) continue;
      const override = overrides.get(session.id);
      if (override?.deleted) continue;
      if (!predicate({ session, override })) continue;
      result.push(buildMeta(session, activeProvider));
    }
    return result;
  }

  async function deleteArchivedTaskImpl(params: {
    taskId: string;
    workspacePath: string;
    workspaceIdentity?: string;
  }): Promise<boolean> {
    const list = await refreshSessions();
    const session = list.find((item) => item.id === params.taskId);
    if (!session) return false;
    const override = overrides.get(session.id);
    if (!override?.archived || override.deleted) return false;
    updateOverride(session.id, { deleted: true, deletedAt: now() });
    emitWorkspaceEvent({
      taskId: session.id,
      reason: "task_deleted",
      workspacePath: session.workspace.trim() || params.workspacePath,
    });
    return true;
  }

  async function buildDeletionPreview(params: {
    taskId: string;
    workspacePath: string;
    workspaceIdentity?: string;
  }): Promise<DeletionPreview> {
    const list = await refreshSessions();
    const session = list.find((item) => item.id === params.taskId);
    const override = session ? overrides.get(session.id) : undefined;
    let blockedReason: DeletionPreview["blockedReason"];
    if (!session || override?.deleted) {
      blockedReason = "not-found";
    } else if (!override?.archived) {
      blockedReason = "not-archived";
    } else if (session.running) {
      blockedReason = "running";
    }
    const revision = `witcode-memory-${params.taskId}-${blockedReason ?? "ready"}`;
    return {
      sessionId: params.taskId,
      revision,
      sessionIds: session && !blockedReason ? [session.id] : [],
      forks: [],
      retainedArtifacts: [],
      deletedFiles: 0,
      ...(blockedReason ? { blockedReason } : {}),
      incomplete: false,
      completed: true,
    };
  }

  // ---- 窗口事件与定时刷新 ----

  const attachedListeners: Array<{
    type: string;
    listener: (...args: any[]) => void;
  }> = [];

  function refreshFromExternalEvent(): void {
    void refreshSessions().catch((error) => {
      console.warn(
        "[witcode] 外部事件触发刷新会话列表失败：",
        formatInvokeError(error),
      );
    });
  }

  function attachWindowListener(type: string): void {
    const target = deps.windowTarget;
    if (!target || typeof target.addEventListener !== "function") return;
    const listener = () => refreshFromExternalEvent();
    try {
      target.addEventListener(type, listener);
      attachedListeners.push({ type, listener });
    } catch {
      // 非浏览器环境的事件目标可能拒绝监听
    }
  }

  if (deps.windowTarget) {
    attachWindowListener("witcode:sessions-changed");
    attachWindowListener("focus");
  }

  let intervalHandle: unknown = null;
  if (deps.autoRefresh !== false) {
    const intervalMs = deps.refreshIntervalMs ?? 15_000;
    if (Number.isFinite(intervalMs) && intervalMs > 0) {
      const schedule =
        deps.setIntervalFn ??
        ((callback: () => void, ms: number) => globalThis.setInterval(callback, ms));
      try {
        intervalHandle = schedule(() => {
          void refreshSessions().catch(() => {
            // 定时刷新失败保持静默，避免反复弹错
          });
        }, intervalMs);
        const maybeUnref = intervalHandle as { unref?: () => void } | null;
        maybeUnref?.unref?.();
      } catch {
        intervalHandle = null;
      }
    }
  }

  const taskService = createFallbackService<TaskService>("zcodeTaskService", {
    initialize: async () => ({ available: true }),

    releaseWorkspacePreparation: async () => {},

    checkCodexConnectivity: async () => ({
      target: "codex",
      reachable: false,
      error: "WitCode 未启用 Codex 连通性检查",
    }),

    listTasks: async () =>
      listVisibleMeta(
        ({ override }) => !override?.pinned && !override?.archived,
      ),

    listPinnedTaskIds: async () => {
      const list = await refreshSessions();
      return list
        .filter((session) => {
          if (isEmptyDraftSession(session)) return false;
          const override = overrides.get(session.id);
          return override?.pinned === true && !override.archived && !override.deleted;
        })
        .map((session) => session.id);
    },

    listPinnedTasks: async () =>
      listVisibleMeta(
        ({ override }) => override?.pinned === true && !override?.archived,
      ),

    listArchivedTasks: async () =>
      listVisibleMeta(({ override }) => override?.archived === true),

    listDeletedTaskIds: async () => {
      const list = await refreshSessions();
      return list
        .filter((session) => overrides.get(session.id)?.deleted === true)
        .map((session) => session.id);
    },

    listPermanentlyDeletedTaskIds: async () => {
      const list = await refreshSessions();
      return list
        .filter((session) => overrides.get(session.id)?.deleted === true)
        .map((session) => session.id);
    },

    listActiveTaskIds: async () => {
      const list = await refreshSessions();
      return list
        .filter((session) => {
          if (!session.running) return false;
          const override = overrides.get(session.id);
          return !override?.deleted;
        })
        .map((session) => session.id);
    },

    listTaskList: async (query) => {
      const list = await refreshSessions();
      const activeProvider = await resolveActiveProvider();
      const candidates: TaskListCandidate[] = [];
      for (const session of list) {
        if (isEmptyDraftSession(session)) continue;
        const override = overrides.get(session.id);
        if (override?.deleted) continue;
        const meta = buildMeta(session, activeProvider);
        candidates.push({
          meta,
          pinned: override?.pinned === true,
          archived: override?.archived === true,
        });
      }
      return queryTaskList(candidates, query);
    },

    getTaskMeta: async (params) => {
      const list = await refreshSessions();
      const session = list.find((item) => item.id === params.taskId);
      if (!session) return null;
      const activeProvider = await resolveActiveProvider();
      return buildMeta(session, activeProvider);
    },

    getTaskSnapshot: async () => null,
    getTaskSnapshotWithEtag: async () => ({ snapshot: null }),
    getTaskSnapshotBody: async () => null,
    getTaskSnapshotRef: async () => null,
    getTaskSnapshotToolCallsSlice: async () => null,
    getTaskConfigOptions: async () => [],
    getTaskModelSelection: async () => null,
    getTaskTokenUsage: async (params: { taskId: string }) => ({
      sessionId: params.taskId,
      totalTokens: 0,
      inputTokens: 0,
      outputTokens: 0,
      reasoningTokens: 0,
      cacheCreationTokens: 0,
      cacheReadTokens: 0,
      modelRequestCount: 0,
      modelErrorCount: 0,
      inputBaselineBySource: {},
    }),
    getWorkspaceProviderConfigFile: async (params: {
      provider?: string;
    }) => ({
      provider: "glm" as const,
      path: "",
      exists: false,
    }),
    getTaskNativeSessionLogFile: async () => ({
      provider: null,
      path: null,
      exists: false,
    }),
    getTaskSessionFilePath: async () => ({ path: "", exists: false }),

    restartWorkspaceProcess: async () => {},

    renameTask: async (params) => {
      const title = params.title.trim();
      if (!title) throw new Error("任务标题不能为空");
      const session = await requireSession(params.taskId);
      updateOverride(session.id, { title, titleOverridden: true });
      const meta = buildMeta(session, await resolveActiveProvider());
      emitWorkspaceEvent({
        taskId: session.id,
        reason: "task_title_changed",
        taskMeta: meta,
        workspacePath: session.workspace.trim() || params.workspacePath,
      });
      return meta;
    },

    setTaskPinned: async (params) => {
      const session = await requireSession(params.taskId);
      updateOverride(session.id, { pinned: params.pinned });
      const meta = buildMeta(session, await resolveActiveProvider());
      emitWorkspaceEvent({
        taskId: session.id,
        reason: params.pinned ? "task_pinned" : "task_unpinned",
        taskMeta: meta,
        workspacePath: session.workspace.trim() || params.workspacePath,
      });
      return meta;
    },

    setTaskUnread: async (params) => {
      const session = await requireSession(params.taskId);
      const override = overrides.get(session.id);
      const currentUnreadAt = override?.unreadAt;
      if (!params.unread) {
        if (params.expectedUnreadAt !== undefined) {
          if (currentUnreadAt === undefined) {
            // 已经读过：幂等返回当前 meta。
            const meta = buildMeta(session, await resolveActiveProvider());
            updateOverride(session.id, { unreadAt: undefined });
            return meta;
          }
          if (currentUnreadAt !== params.expectedUnreadAt) {
            throw new Error("task-unread-state-changed");
          }
        }
        updateOverride(session.id, { unreadAt: undefined });
      } else {
        updateOverride(session.id, { unreadAt: now() });
      }
      const meta = buildMeta(session, await resolveActiveProvider());
      emitWorkspaceEvent({
        taskId: session.id,
        reason: "task_meta_changed",
        taskMeta: meta,
        workspacePath: session.workspace.trim() || params.workspacePath,
      });
      return meta;
    },

    archiveTask: async (params) => {
      const session = await requireSession(params.taskId);
      updateOverride(session.id, { archived: true });
      const meta = buildMeta(session, await resolveActiveProvider());
      emitWorkspaceEvent({
        taskId: session.id,
        reason: "task_archived",
        taskMeta: meta,
        workspacePath: session.workspace.trim() || params.workspacePath,
      });
      return meta;
    },

    unarchiveTask: async (params) => {
      const session = await requireSession(params.taskId);
      updateOverride(session.id, { archived: false });
      const meta = buildMeta(session, await resolveActiveProvider());
      emitWorkspaceEvent({
        taskId: session.id,
        reason: "task_unarchived",
        taskMeta: meta,
        workspacePath: session.workspace.trim() || params.workspacePath,
      });
      return meta;
    },

    deleteTask: async (params) => {
      const session = await requireSession(params.taskId);
      updateOverride(session.id, { deleted: true, deletedAt: now() });
      emitWorkspaceEvent({
        taskId: session.id,
        reason: "task_deleted",
        workspacePath: session.workspace.trim() || params.workspacePath,
      });
    },

    deleteArchivedTask: async (params) => deleteArchivedTaskImpl(params),

    deleteArchivedTasks: async (params): Promise<ArchivedDeletionResult> => {
      const deletedTaskIds: string[] = [];
      const skippedTaskIds: string[] = [];
      for (const taskId of params.taskIds) {
        const deleted = await deleteArchivedTaskImpl({
          taskId,
          workspacePath: params.workspacePath,
          workspaceIdentity: params.workspaceIdentity,
        });
        if (deleted) deletedTaskIds.push(taskId);
        else skippedTaskIds.push(taskId);
      }
      if (deletedTaskIds.length > 0) {
        emitWorkspaceEvent({
          reason: "task_deleted",
          workspacePath: params.workspacePath,
        });
      }
      return { deletedTaskIds, skippedTaskIds, failedTaskIds: [] };
    },

    previewArchivedTaskDeletion: async (params) => buildDeletionPreview(params),

    previewArchivedTaskDeletions: async (params): Promise<DeletionBatchResult> => {
      const results: DeletionBatchResult["results"] = [];
      for (const task of params.tasks) {
        results.push({ preview: await buildDeletionPreview(task) });
      }
      return { results };
    },

    permanentlyDeleteArchivedTask: async (
      params,
    ): Promise<DeletionResult> => {
      const list = await refreshSessions();
      const session = list.find((item) => item.id === params.taskId);
      if (!session) {
        return {
          sessionId: params.taskId,
          status: "blocked",
          sessionIds: [],
          retainedArtifacts: 0,
          reason: "not-found",
        };
      }
      const override = overrides.get(session.id);
      if (override?.deleted) {
        return {
          sessionId: session.id,
          status: "blocked",
          sessionIds: [],
          retainedArtifacts: 0,
          reason: "not-found",
        };
      }
      if (!override?.archived) {
        return {
          sessionId: session.id,
          status: "blocked",
          sessionIds: [],
          retainedArtifacts: 0,
          reason: "not-archived",
        };
      }
      if (session.running) {
        return {
          sessionId: session.id,
          status: "blocked",
          sessionIds: [],
          retainedArtifacts: 0,
          reason: "running",
        };
      }
      updateOverride(session.id, { deleted: true, deletedAt: now() });
      emitWorkspaceEvent({
        taskId: session.id,
        reason: "task_deleted",
        workspacePath: session.workspace.trim() || params.workspacePath,
      });
      return {
        sessionId: session.id,
        status: "deleted",
        sessionIds: [session.id],
        retainedArtifacts: 0,
      };
    },

    onDynamicWorkspaceEvent: (workspace) => {
      return (listener) => {
        const subscriber: WorkspaceSubscriber = {
          scope: normalizeScopedWorkspace(workspace),
          listener,
        };
        workspaceSubscribers.add(subscriber);
        let disposed = false;
        return {
          dispose() {
            if (disposed) return;
            disposed = true;
            workspaceSubscribers.delete(subscriber);
          },
        };
      };
    },

    onError: errorEmitter.event,
  });

  return {
    zcodeTaskService: taskService,
    refreshSessions,
    async readProjectTree(params) {
      if (params?.hostId && params.hostId !== "local") {
        return { projects: [], tasks: [] };
      }
      const workspacePath = await resolveWorkspacePath();
      const list = await refreshSessions();
      const activeProvider = await resolveActiveProvider();
      return buildProjectTree({
        workspacePath,
        sessions: list,
        overrides,
        activeProvider,
        nowMs: now(),
        includeDeletedTasks: params?.includeDeletedTasks,
      });
    },
    async prepareProjectSession(): Promise<ProjectDirectories> {
      const workspacePath = await resolveWorkspacePath();
      return {
        workspacePath,
        additionalDirectories: [],
        projectId: projectIdForWorkspace(workspacePath),
      };
    },
    notifyWorkspaceChanged(): void {
      const workspacePath = settingsStore.getWorkspacePath();
      emitWorkspaceEvent({
        reason: "task_meta_changed",
        workspacePath: workspacePath || undefined,
      });
    },
    dispose(): void {
      const target = deps.windowTarget;
      for (const { type, listener } of attachedListeners) {
        try {
          target?.removeEventListener(type, listener);
        } catch {
          // ignore
        }
      }
      attachedListeners.length = 0;
      if (intervalHandle !== null) {
        try {
          if (deps.clearIntervalFn) {
            deps.clearIntervalFn(intervalHandle);
          } else {
            globalThis.clearInterval(
              intervalHandle as ReturnType<typeof setInterval>,
            );
          }
        } catch {
          // ignore
        }
        intervalHandle = null;
      }
      workspaceSubscribers.clear();
      errorEmitter.clear();
    },
  };
}
