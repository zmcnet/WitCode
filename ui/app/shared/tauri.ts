import { invoke as tauriInvoke } from "@tauri-apps/api/core";

/** 与 `@tauri-apps/api/core` 的 invoke 兼容的最小函数签名（便于单测注入）。 */
export type InvokeFn = <T = unknown>(
  command: string,
  args?: Record<string, unknown>,
) => Promise<T>;

interface TauriRuntimeTarget {
  __TAURI_INTERNALS__?: unknown;
  __TAURI__?: unknown;
}

/** 判断当前全局环境是否注入了 Tauri 运行时桥接。 */
export function isTauriRuntime(target: unknown = globalThis): boolean {
  if (!target || typeof target !== "object") return false;
  const candidate = target as TauriRuntimeTarget;
  return (
    candidate.__TAURI_INTERNALS__ !== undefined ||
    candidate.__TAURI__ !== undefined
  );
}

/**
 * 创建 Tauri invoke 封装。
 * 在非 Tauri 环境中给出明确的中文错误，而不是静默返回空值伪造成功。
 */
export function createTauriInvoke(invokeImpl?: InvokeFn): InvokeFn {
  if (invokeImpl) return invokeImpl;
  return async <T,>(
    command: string,
    args?: Record<string, unknown>,
  ): Promise<T> => {
    if (!isTauriRuntime()) {
      throw new Error(
        `WitCode 桌面桥接不可用（未检测到 Tauri 运行时），无法调用命令 ${command}`,
      );
    }
    return tauriInvoke<T>(command, args);
  };
}

/** 把任意抛出值归一化 Error，并附带中文可读消息。 */
export function toError(error: unknown, fallback = "未知错误"): Error {
  if (error instanceof Error) {
    return error;
  }
  if (typeof error === "string" && error.trim().length > 0) {
    return new Error(error);
  }
  if (error && typeof error === "object") {
    const record = error as { message?: unknown; error?: unknown };
    if (typeof record.message === "string" && record.message.trim().length > 0) {
      return new Error(record.message);
    }
    if (typeof record.error === "string" && record.error.trim().length > 0) {
      return new Error(record.error);
    }
    try {
      const serialized = JSON.stringify(error);
      if (serialized && serialized !== "{}") {
        return new Error(serialized);
      }
    } catch {
      // ignore circular structures
    }
  }
  return new Error(fallback);
}

export function formatInvokeError(error: unknown): string {
  return toError(error, String(error)).message;
}
