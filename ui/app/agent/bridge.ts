import { Channel, invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen as tauriListen, type UnlistenFn } from "@tauri-apps/api/event";

/** Minimal invoke signature compatible with `@tauri-apps/api/core`. */
export type AgentInvokeFn = <T = unknown>(
  command: string,
  args?: Record<string, unknown>,
) => Promise<T>;

export interface AgentEventEnvelope<T> {
  payload: T;
}

/** Minimal listen signature compatible with `@tauri-apps/api/event`. */
export type AgentListenFn = <T = unknown>(
  event: string,
  handler: (event: AgentEventEnvelope<T>) => void,
) => Promise<UnlistenFn | (() => void)>;

/** Minimal Tauri Channel shape used for projection subscriptions. */
export interface AgentChannel<T> {
  onmessage: ((message: T) => void) | null;
}

export interface AgentBridge {
  invoke: AgentInvokeFn;
  listen: AgentListenFn;
  createChannel<T>(): AgentChannel<T>;
}

export interface CreateTauriAgentBridgeOptions {
  invoke?: AgentInvokeFn;
  listen?: AgentListenFn;
  createChannel?: <T>() => AgentChannel<T>;
}

interface TauriRuntimeTarget {
  __TAURI_INTERNALS__?: unknown;
  __TAURI__?: unknown;
}

export function isTauriRuntime(target: unknown = globalThis): boolean {
  if (!target || typeof target !== "object") return false;
  const candidate = target as TauriRuntimeTarget;
  return (
    candidate.__TAURI_INTERNALS__ !== undefined ||
    candidate.__TAURI__ !== undefined
  );
}

function readErrorText(error: unknown): string {
  if (error instanceof Error) return error.message ?? "";
  if (typeof error === "string") return error;
  if (error && typeof error === "object") {
    const record = error as { message?: unknown; error?: unknown; reason?: unknown };
    for (const value of [record.message, record.error, record.reason]) {
      if (typeof value === "string" && value.trim().length > 0) return value;
    }
    try {
      const serialized = JSON.stringify(error);
      if (serialized && serialized !== "{}") return serialized;
    } catch {
      // ignore circular values
    }
  }
  return "";
}

/**
 * Translates bridge/Rust failures into readable Chinese messages without
 * hiding the underlying backend reason.
 */
export function toReadableError(error: unknown, fallback = "WitCode 本地后端调用失败"): Error {
  const raw = readErrorText(error).trim();
  if (!raw) return new Error(fallback);

  if (
    /__TAURI_INTERNALS__|__TAURI__|transformCallback|reading 'invoke'|Cannot read properties of undefined|undefined is not an object/i.test(
      raw,
    )
  ) {
    return new Error("当前不在 WitCode 桌面窗口内，无法连接本地 WitCode 后端服务");
  }

  const rules: Array<{
    pattern: RegExp;
    replace: string | ((match: RegExpMatchArray) => string);
  }> = [
    { pattern: /^message text must not be empty$/iu, replace: "消息内容不能为空" },
    {
      pattern: /^message text exceeds (\d+) characters$/iu,
      replace: (match) => `消息内容超过 ${match[1]} 个字符上限`,
    },
    {
      pattern: /^invalid session id:\s*(.*)$/iu,
      replace: (match) => `会话 ID 无效：${match[1]}`,
    },
    {
      pattern: /^session is not open:\s*(.*)$/iu,
      replace: (match) => `会话尚未打开：${match[1]}`,
    },
    {
      pattern: /^当前会话已有运行中的 turn$/u,
      replace: "当前会话已有正在运行的任务，请先停止或等待完成",
    },
    {
      pattern: /^设置已变更，当前 turn 仍在运行；请先取消或等待结束$/u,
      replace: "设置已变更，当前任务仍在运行；请先停止或等待结束",
    },
    {
      pattern: /^failed to send initial snapshot:\s*(.*)$/iu,
      replace: (match) => `初始化会话订阅失败：${match[1]}`,
    },
  ];
  for (const rule of rules) {
    const match = raw.match(rule.pattern);
    if (!match) continue;
    return new Error(typeof rule.replace === "string" ? rule.replace : rule.replace(match));
  }
  return new Error(raw);
}

export function createTauriAgentBridge(
  overrides: CreateTauriAgentBridgeOptions = {},
): AgentBridge {
  return {
    invoke:
      overrides.invoke ??
      (async <T = unknown>(command: string, args?: Record<string, unknown>): Promise<T> => {
        if (!isTauriRuntime()) {
          throw new Error("当前不在 WitCode 桌面窗口内，无法连接本地 WitCode 后端服务");
        }
        return tauriInvoke<T>(command, args);
      }),
    listen:
      overrides.listen ??
      (async <T = unknown>(
        event: string,
        handler: (envelope: AgentEventEnvelope<T>) => void,
      ): Promise<UnlistenFn> => {
        if (!isTauriRuntime()) {
          throw new Error("当前不在 WitCode 桌面窗口内，无法连接本地 WitCode 后端服务");
        }
        return tauriListen<T>(event, handler);
      }),
    createChannel:
      overrides.createChannel ??
      (<T,>() => new Channel<T>() as unknown as AgentChannel<T>),
  };
}
