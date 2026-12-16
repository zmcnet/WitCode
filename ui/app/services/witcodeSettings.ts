/**
 * WitCode 原生设置（密钥库 + 运行设置）对 Rust `settings_*` / `secrets_*` 命令的封装。
 *
 * 所有读写都复用 `createWitCodeAccessor` 内部的 settingsStore / providerRegistry，
 * 保存密钥或运行设置后会刷新共享缓存并通知 ZCode provider/model 订阅者，
 * 避免设置页与模型设置视图之间出现陈旧状态。
 */
import type { IServiceAccessor } from "@zcode/services";
import {
  getWitCodeAccessorInternals,
  type WitCodeAccessorInternals,
} from "./accessor.js";
import {
  stripSettingsView,
  type RustSecretsStatus,
  type RustSettings,
  type RustSettingsView,
} from "./rust.js";
import { formatInvokeError } from "../shared/tauri.js";

export const MIN_MAX_STEPS_PER_TURN = 1;
export const MAX_MAX_STEPS_PER_TURN = 64;
export const WITCODE_SECRET_PASSWORD_REQUIRED = "请输入主密码";

export interface WitcodeRuntimeSettings {
  streaming_enabled: boolean;
  max_steps_per_turn: number;
  session_budget_usd: number | null;
  workspace_root: string | null;
}

export type WitcodeRuntimeSettingsPatch = Partial<WitcodeRuntimeSettings>;

export interface WitcodeRuntimeSettingsForm {
  streamingEnabled: boolean;
  maxSteps: string;
  budgetUsd: string;
  workspaceRoot: string;
}

export type WitcodeRuntimeFormErrorField = "maxSteps" | "budget" | "workspaceRoot";

export type ParseWitcodeRuntimeSettingsFormResult =
  | { ok: true; settings: WitcodeRuntimeSettings }
  | { ok: false; field: WitcodeRuntimeFormErrorField; message: string };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function requireInternals(services: IServiceAccessor): WitCodeAccessorInternals {
  const internals = getWitCodeAccessorInternals(services);
  if (!internals) {
    throw new Error("WitCode 桌面服务尚未初始化，无法访问原生设置");
  }
  return internals;
}

async function invokeCommand<T>(
  internals: WitCodeAccessorInternals,
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  try {
    return await internals.invoke<T>(command, args);
  } catch (error) {
    // Rust 返回的错误字符串已经带中文前缀；原样透传给界面展示。
    throw new Error(formatInvokeError(error));
  }
}

// ── 运行设置映射与校验 ──

export function extractWitcodeRuntimeSettings(
  view: RustSettingsView,
): WitcodeRuntimeSettings {
  return {
    streaming_enabled: view.streaming_enabled,
    max_steps_per_turn: view.max_steps_per_turn,
    session_budget_usd: view.session_budget_usd,
    workspace_root: view.workspace_root,
  };
}

/** 校验局部更新并归一化可空字段；非法值抛出中文错误。 */
export function validateWitcodeRuntimeSettingsPatch(
  patch: unknown,
): WitcodeRuntimeSettingsPatch {
  if (!isRecord(patch)) {
    throw new Error("运行设置更新必须是对象");
  }
  const result: WitcodeRuntimeSettingsPatch = {};

  if (Object.prototype.hasOwnProperty.call(patch, "streaming_enabled")) {
    const value = patch.streaming_enabled;
    if (typeof value !== "boolean") {
      throw new Error("streaming_enabled 必须是布尔值");
    }
    result.streaming_enabled = value;
  }

  if (Object.prototype.hasOwnProperty.call(patch, "max_steps_per_turn")) {
    const value = patch.max_steps_per_turn;
    if (
      typeof value !== "number" ||
      !Number.isFinite(value) ||
      !Number.isInteger(value) ||
      value < MIN_MAX_STEPS_PER_TURN ||
      value > MAX_MAX_STEPS_PER_TURN
    ) {
      throw new Error("每 turn 最大步数必须是 1 到 64 之间的整数");
    }
    result.max_steps_per_turn = value;
  }

  if (Object.prototype.hasOwnProperty.call(patch, "session_budget_usd")) {
    const value = patch.session_budget_usd;
    if (value === null) {
      result.session_budget_usd = null;
    } else if (
      typeof value === "number" &&
      Number.isFinite(value) &&
      value > 0
    ) {
      result.session_budget_usd = value;
    } else {
      // 与 Rust Settings::validate 一致：写入时必须是有限正数，0 表示不限制请留空。
      throw new Error("会话预算必须为大于 0 的数字，或留空表示不限制");
    }
  }

  if (Object.prototype.hasOwnProperty.call(patch, "workspace_root")) {
    const value = patch.workspace_root;
    if (value === null) {
      result.workspace_root = null;
    } else if (typeof value === "string") {
      const trimmed = value.trim();
      result.workspace_root = trimmed.length > 0 ? trimmed : null;
    } else {
      throw new Error("工作区根目录必须是目录路径字符串或 null");
    }
  }

  return result;
}

/** 基于最新完整 SettingsView 生成可回传 settings_save 的完整 Settings（保留 providers 等字段）。 */
export function applyWitcodeRuntimeSettingsPatch(
  view: RustSettingsView,
  patch: WitcodeRuntimeSettingsPatch,
): RustSettings {
  const validated = validateWitcodeRuntimeSettingsPatch(patch);
  return {
    ...stripSettingsView(view),
    ...validated,
  };
}

export async function getWitcodeRuntimeSettings(
  services: IServiceAccessor,
): Promise<WitcodeRuntimeSettings> {
  const internals = requireInternals(services);
  const view = await internals.settingsStore.getRustView();
  return extractWitcodeRuntimeSettings(view);
}

export async function saveWitcodeRuntimeSettings(
  services: IServiceAccessor,
  patch: WitcodeRuntimeSettingsPatch,
): Promise<WitcodeRuntimeSettings> {
  const internals = requireInternals(services);
  const validated = validateWitcodeRuntimeSettingsPatch(patch);
  const current = await internals.settingsStore.getRustView();
  const next: RustSettings = {
    ...stripSettingsView(current),
    ...validated,
  };
  // saveRustSettings 负责 settings_save → settings_get 刷新缓存，并通知
  // settingsStore 的保存监听者（providerRegistry 会同步并 emit 给 ZCode 订阅者）。
  const saved = await internals.settingsStore.saveRustSettings(next);
  return extractWitcodeRuntimeSettings(saved);
}

// ── 表单状态辅助（供设置页控件使用） ──

export function runtimeSettingsToForm(
  settings: WitcodeRuntimeSettings,
): WitcodeRuntimeSettingsForm {
  return {
    streamingEnabled: settings.streaming_enabled,
    maxSteps: String(settings.max_steps_per_turn),
    budgetUsd:
      settings.session_budget_usd === null
        ? ""
        : String(settings.session_budget_usd),
    workspaceRoot: settings.workspace_root ?? "",
  };
}

export function isWitcodeSettingsFormDirty(
  initial: WitcodeRuntimeSettingsForm,
  current: WitcodeRuntimeSettingsForm,
): boolean {
  return (
    initial.streamingEnabled !== current.streamingEnabled ||
    initial.maxSteps !== current.maxSteps ||
    initial.budgetUsd !== current.budgetUsd ||
    initial.workspaceRoot !== current.workspaceRoot
  );
}

export function parseWitcodeRuntimeSettingsForm(
  form: WitcodeRuntimeSettingsForm,
): ParseWitcodeRuntimeSettingsFormResult {
  const maxStepsRaw = form.maxSteps.trim();
  if (!/^\d+$/.test(maxStepsRaw)) {
    return {
      ok: false,
      field: "maxSteps",
      message: "每 turn 最大步数必须是 1 到 64 之间的整数",
    };
  }
  const maxSteps = Number(maxStepsRaw);
  if (
    !Number.isSafeInteger(maxSteps) ||
    maxSteps < MIN_MAX_STEPS_PER_TURN ||
    maxSteps > MAX_MAX_STEPS_PER_TURN
  ) {
    return {
      ok: false,
      field: "maxSteps",
      message: "每 turn 最大步数必须是 1 到 64 之间的整数",
    };
  }

  const budgetRaw = form.budgetUsd.trim();
  let sessionBudgetUsd: number | null = null;
  if (budgetRaw.length > 0) {
    const parsed = Number(budgetRaw);
    if (!Number.isFinite(parsed) || parsed <= 0) {
      return {
        ok: false,
        field: "budget",
        message: "会话预算必须为大于 0 的数字，或留空表示不限制",
      };
    }
    sessionBudgetUsd = parsed;
  }

  const workspaceRoot = form.workspaceRoot.trim();
  return {
    ok: true,
    settings: {
      streaming_enabled: form.streamingEnabled,
      max_steps_per_turn: maxSteps,
      session_budget_usd: sessionBudgetUsd,
      workspace_root: workspaceRoot.length > 0 ? workspaceRoot : null,
    },
  };
}

// ── 密钥库操作 ──

export function normalizeSecretsStatus(raw: unknown): RustSecretsStatus {
  if (
    !isRecord(raw) ||
    typeof raw.initialized !== "boolean" ||
    typeof raw.unlocked !== "boolean"
  ) {
    throw new Error("WitCode 后端 secrets_status 返回了无效的密钥库状态");
  }
  return { initialized: raw.initialized, unlocked: raw.unlocked };
}

async function refreshProviderViewsAfterSecretsChange(
  internals: WitCodeAccessorInternals,
): Promise<void> {
  try {
    // 刷新 settingsStore 的 Rust 视图缓存（含 secrets / configured_providers），
    // 并让 providerRegistry 递增 revision、emit 给 provider/model 视图订阅者。
    await internals.refreshProviderViews("witcode-secrets");
  } catch (error) {
    console.warn(
      "[witcode] 密钥库变更后刷新供应商视图失败：",
      formatInvokeError(error),
    );
  }
}

export async function getSecretsStatus(
  services: IServiceAccessor,
): Promise<RustSecretsStatus> {
  const internals = requireInternals(services);
  const raw = await invokeCommand<unknown>(internals, "secrets_status");
  return normalizeSecretsStatus(raw);
}

export async function initializeSecrets(
  services: IServiceAccessor,
  password: string,
): Promise<void> {
  if (typeof password !== "string" || password.length === 0) {
    throw new Error(WITCODE_SECRET_PASSWORD_REQUIRED);
  }
  const internals = requireInternals(services);
  await invokeCommand(internals, "secrets_initialize", { password });
  await refreshProviderViewsAfterSecretsChange(internals);
}

export async function unlockSecrets(
  services: IServiceAccessor,
  password: string,
): Promise<void> {
  if (typeof password !== "string" || password.length === 0) {
    throw new Error(WITCODE_SECRET_PASSWORD_REQUIRED);
  }
  const internals = requireInternals(services);
  await invokeCommand(internals, "secrets_unlock", { password });
  await refreshProviderViewsAfterSecretsChange(internals);
}

export async function lockSecrets(services: IServiceAccessor): Promise<void> {
  const internals = requireInternals(services);
  await invokeCommand(internals, "secrets_lock");
  await refreshProviderViewsAfterSecretsChange(internals);
}
