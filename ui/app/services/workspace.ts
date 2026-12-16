import { formatInvokeError, type InvokeFn } from "../shared/tauri.js";
import {
  normalizeFileStat,
  normalizeRustSettingsView,
  normalizeWorkspaceEnsureResult,
  type WorkspaceEnsureResult,
} from "./rust.js";

/**
 * 仅当 settings.workspace_root 指向一个真实存在的目录时才回退采用它；
 * 避免旧的无效路径让启动流程卡死或打开不存在的目录。
 */
export async function resolveWorkspaceFromSettings(
  invoke: InvokeFn,
): Promise<string | undefined> {
  try {
    const raw = await invoke<unknown>("settings_get");
    const settings = normalizeRustSettingsView(raw);
    const root = settings.workspace_root?.trim();
    if (!root) return undefined;
    try {
      const statRaw = await invoke<unknown>("zcode_fs_stat", { path: root });
      const stat = normalizeFileStat(statRaw, root);
      if (stat?.type === "directory") return root;
    } catch (error) {
      console.warn(
        "[witcode] settings.workspace_root 校验失败，忽略旧路径：",
        formatInvokeError(error),
      );
    }
  } catch (error) {
    console.warn(
      "[witcode] 读取 settings.workspace_root 失败：",
      formatInvokeError(error),
    );
  }
  return undefined;
}

/**
 * 调用 Rust `zcode_workspace_ensure` 确保工作区存在；失败时仅回退到经 stat 校验的
 * settings.workspace_root。都失败则抛出中文错误。
 */
export async function ensureWorkspaceDirectory(
  invoke: InvokeFn,
): Promise<WorkspaceEnsureResult> {
  try {
    const raw = await invoke<unknown>("zcode_workspace_ensure");
    const normalized = normalizeWorkspaceEnsureResult(raw);
    if (normalized?.path) return normalized;
    throw new Error("zcode_workspace_ensure 返回了空的工作区路径");
  } catch (error) {
    const fallback = await resolveWorkspaceFromSettings(invoke);
    if (fallback) return { path: fallback, created: false };
    throw new Error(`准备 WitCode 工作区失败：${formatInvokeError(error)}`);
  }
}

/**
 * 启动时的初始工作区解析：以 `zcode_workspace_ensure` 为权威来源；
 * 若失败则尝试 settings.workspace_root 且必须通过 zcode_fs_stat 目录校验。
 * 返回 undefined 时由 Root 走 ensureConversationWorkspace 兜底（会再次显式报错）。
 */
export async function resolveInitialWorkspacePath(
  invoke: InvokeFn,
): Promise<string | undefined> {
  try {
    const raw = await invoke<unknown>("zcode_workspace_ensure");
    const normalized = normalizeWorkspaceEnsureResult(raw);
    if (normalized?.path) return normalized.path;
  } catch (error) {
    console.warn(
      "[witcode] zcode_workspace_ensure 失败，尝试回退 settings.workspace_root：",
      formatInvokeError(error),
    );
  }
  return resolveWorkspaceFromSettings(invoke);
}
