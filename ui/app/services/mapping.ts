import type { AppSettings, Locale, ZCodeTaskMeta } from "@zcode/shared";
import { SUPPORTED_LOCALES } from "@zcode/shared";
import type {
  ModelSelection,
  ModelSelectionView,
  ModelSelectionViewInput,
  ProviderConfigObject,
  ProviderSettingsTemplateView,
  ProviderSettingsView,
  RegistryModelConfigObject,
  SavePersonalModelDraftInput,
} from "@zcode/provider";
import type {
  ProjectTask,
  ProjectTree,
  VirtualProject,
  ZCodeTaskListQuery,
  ZCodeTaskListResult,
} from "@zcode/services";
import {
  stripSettingsView,
  type RustProviderConfig,
  type RustProviderProtocol,
  type RustSessionSummary,
  type RustSettings,
  type RustSettingsView,
} from "./rust.js";

/** ZCode 专有偏好的本地持久化键（不写入 Rust Settings）。 */
export const ZCODE_PREFS_STORAGE_KEY = "witcode.zcode.settings.v1";

export const WITCODE_OPENAI_TEMPLATE_ID = "witcode-openai-compatible";
export const WITCODE_ANTHROPIC_TEMPLATE_ID = "witcode-anthropic";
export const WITCODE_DEFAULT_PROVIDER_ID = "witcode-default";
export const WITCODE_DEFAULT_MODEL_ID = "default";
export const MASKED_API_KEY = "********";
export const REASONING_LEVEL_DISABLED = "disabled";
export const DEFAULT_CONTEXT_WINDOW = 128_000;
export const DEFAULT_MAX_OUTPUT_TOKENS = 8_192;
export const MAX_SYSTEM_PROMPT_CHARS = 65_536;

export const RUST_SETTINGS_PATCH_ALIASES: Record<string, readonly string[]> = {
  system_prompt: ["systemPrompt", "system_prompt"],
  streaming_enabled: ["streamingEnabled", "streaming_enabled"],
  workspace_root: ["workspaceRoot", "workspace_root"],
  session_budget_usd: ["sessionBudgetUsd", "session_budget_usd"],
  max_steps_per_turn: ["maxStepsPerTurn", "max_steps_per_turn"],
};

const RUST_SETTINGS_PATCH_KEYS = new Set(
  Object.values(RUST_SETTINGS_PATCH_ALIASES).flat(),
);

/** 由 Rust Settings 权威提供或由适配层固定、不写入 localStorage 的键。 */
const FORCED_OR_RUST_ZCODE_KEYS = new Set([
  ...RUST_SETTINGS_PATCH_KEYS,
  "providerFamilyDomain",
  "providerFamilyDomainMigrated",
  "providerFamilyDomainUpdatedAt",
  "lastActiveWorkspace",
  "lastWorkspaceSession",
]);

export interface WitCodeAppSettings extends AppSettings {
  /** 以下为 Rust Settings 的只读映射扩展字段，方便设置页读取。 */
  systemPrompt?: string;
  streamingEnabled?: boolean;
  workspaceRoot?: string | null;
  sessionBudgetUsd?: number | null;
  maxStepsPerTurn?: number;
}

export function isSupportedLocale(value: unknown): value is Locale {
  return typeof value === "string" && (SUPPORTED_LOCALES as readonly string[]).includes(value);
}

export function createDefaultZcodeSettings(): WitCodeAppSettings {
  return {
    recentProjects: [],
    locale: "zh-CN",
    providerFamilyDomain: "zai",
    providerFamilyDomainMigrated: true,
    providerFamilyDomainUpdatedAt: 0,
    lastActiveWorkspace: null,
    lastWorkspaceSession: [],
  };
}

/**
 * 过滤从 localStorage 读出的 ZCode 偏好：只做形状校验，损坏字段回退默认值。
 */
export function normalizeStoredZcodePreferences(raw: unknown): Partial<WitCodeAppSettings> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const input = raw as Record<string, unknown>;
  const output: Record<string, unknown> = {};

  for (const [key, value] of Object.entries(input)) {
    if (FORCED_OR_RUST_ZCODE_KEYS.has(key)) continue;
    if (value === undefined) continue;
    output[key] = value;
  }

  if ("recentProjects" in input) {
    const projects = Array.isArray(input.recentProjects)
      ? input.recentProjects
          .filter((item): item is string => typeof item === "string" && item.trim().length > 0)
          .slice(0, 10)
      : [];
    output.recentProjects = projects;
  }

  if ("locale" in input) {
    output.locale = isSupportedLocale(input.locale) ? input.locale : "zh-CN";
  }

  if ("lastActiveTabIndex" in input) {
    const index = input.lastActiveTabIndex;
    if (typeof index === "number" && Number.isFinite(index) && index >= 0) {
      output.lastActiveTabIndex = Math.trunc(index);
    } else {
      delete output.lastActiveTabIndex;
    }
  }

  return output as Partial<WitCodeAppSettings>;
}

/** 计算一次 settingService.update(patch) 中属于 ZCode 偏好（可本地持久化）的部分。 */
export function computeZcodePreferenceChanges(patch: Record<string, unknown>): {
  updates: Record<string, unknown>;
  removals: string[];
} {
  const updates: Record<string, unknown> = {};
  const removals: string[] = [];
  for (const [key, value] of Object.entries(patch)) {
    if (FORCED_OR_RUST_ZCODE_KEYS.has(key)) continue;
    if (value === undefined) {
      removals.push(key);
    } else {
      updates[key] = value;
    }
  }
  if (Array.isArray(updates.recentProjects)) {
    updates.recentProjects = updates.recentProjects
      .filter((item): item is string => typeof item === "string" && item.trim().length > 0)
      .slice(0, 10);
  }
  if ("locale" in updates) {
    updates.locale = isSupportedLocale(updates.locale) ? updates.locale : "zh-CN";
  }
  return { updates, removals };
}

/**
 * 把 Rust settings_get 的结果映射为 ZCode AppSettings。
 * 关键门禁字段：providerFamilyDomain 固定为非空真值 "zai" 且 migrated=true，
 * lastActiveWorkspace=null / lastWorkspaceSession=[] 避免欢迎页或恢复旧会话。
 */
export function mapRustSettingsToAppSettings(
  rust: RustSettingsView,
  storedPrefs: Partial<WitCodeAppSettings>,
  _nowMs: number,
): WitCodeAppSettings {
  const base = createDefaultZcodeSettings();
  const merged: Record<string, unknown> = { ...base, ...storedPrefs };

  const recentProjects = Array.isArray(merged.recentProjects)
    ? (merged.recentProjects as unknown[])
        .filter((item): item is string => typeof item === "string" && item.trim().length > 0)
        .slice(0, 10)
    : [];
  const locale = isSupportedLocale(merged.locale) ? merged.locale : "zh-CN";
  const domainUpdatedAt =
    typeof merged.providerFamilyDomainUpdatedAt === "number" &&
    Number.isFinite(merged.providerFamilyDomainUpdatedAt)
      ? merged.providerFamilyDomainUpdatedAt
      : 0;

  return {
    ...(merged as unknown as AppSettings),
    recentProjects,
    locale,
    providerFamilyDomain: "zai",
    providerFamilyDomainMigrated: true,
    providerFamilyDomainUpdatedAt: domainUpdatedAt,
    lastActiveWorkspace: null,
    lastWorkspaceSession: [],
    systemPrompt: rust.system_prompt,
    streamingEnabled: rust.streaming_enabled,
    workspaceRoot: rust.workspace_root,
    sessionBudgetUsd: rust.session_budget_usd,
    maxStepsPerTurn: rust.max_steps_per_turn,
  };
}

function readPatchValue(
  patch: Record<string, unknown>,
  field: string,
): { present: boolean; value: unknown } {
  const aliases = RUST_SETTINGS_PATCH_ALIASES[field] ?? [field];
  for (const key of aliases) {
    if (Object.prototype.hasOwnProperty.call(patch, key)) {
      return { present: true, value: patch[key] };
    }
  }
  return { present: false, value: undefined };
}

function validateHttpUrl(value: string): boolean {
  try {
    const parsed = new URL(value);
    return (parsed.protocol === "http:" || parsed.protocol === "https:") && Boolean(parsed.hostname);
  } catch {
    return false;
  }
}

export function isValidHttpUrl(value: string): boolean {
  return validateHttpUrl(value.trim());
}

/**
 * 把 ZCode settingService.update 的局部 patch 映射为完整 Rust Settings（必要时）。
 * 仅处理有 Rust 对应字段的变更；不修改 providers/memory_policy 等其余字段。
 * 值非法时抛出中文错误。
 */
export function resolveRustSettingsPatch(
  rust: RustSettingsView,
  patch: Record<string, unknown>,
): { nextRust: RustSettings | null; changedFields: string[] } {
  const changedFields: string[] = [];
  let next: RustSettings | null = null;
  const ensureNext = (): RustSettings => {
    if (!next) next = stripSettingsView(rust);
    return next;
  };

  const systemPrompt = readPatchValue(patch, "system_prompt");
  if (systemPrompt.present) {
    if (typeof systemPrompt.value !== "string") {
      throw new Error("系统提示词必须是字符串");
    }
    const value = systemPrompt.value;
    if (value.length > MAX_SYSTEM_PROMPT_CHARS) {
      throw new Error(`系统提示词不能超过 ${MAX_SYSTEM_PROMPT_CHARS} 个字符`);
    }
    if (value !== rust.system_prompt) {
      ensureNext().system_prompt = value;
      changedFields.push("system_prompt");
    }
  }

  const streamingEnabled = readPatchValue(patch, "streaming_enabled");
  if (streamingEnabled.present) {
    if (typeof streamingEnabled.value !== "boolean") {
      throw new Error("streamingEnabled 必须是布尔值");
    }
    if (streamingEnabled.value !== rust.streaming_enabled) {
      ensureNext().streaming_enabled = streamingEnabled.value;
      changedFields.push("streaming_enabled");
    }
  }

  const workspaceRoot = readPatchValue(patch, "workspace_root");
  if (workspaceRoot.present) {
    const value = workspaceRoot.value;
    if (value !== null && typeof value !== "string") {
      throw new Error("workspaceRoot 必须是目录路径字符串或 null");
    }
    const normalized = typeof value === "string" ? value.trim() : "";
    const nextValue = normalized.length > 0 ? normalized : null;
    if (nextValue !== rust.workspace_root) {
      ensureNext().workspace_root = nextValue;
      changedFields.push("workspace_root");
    }
  }

  const sessionBudgetUsd = readPatchValue(patch, "session_budget_usd");
  if (sessionBudgetUsd.present) {
    const value = sessionBudgetUsd.value;
    if (value !== null) {
      if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
        throw new Error("会话预算必须为大于 0 的数字，或 null 表示不限制");
      }
    }
    if (value !== rust.session_budget_usd) {
      ensureNext().session_budget_usd = value as number | null;
      changedFields.push("session_budget_usd");
    }
  }

  const maxStepsPerTurn = readPatchValue(patch, "max_steps_per_turn");
  if (maxStepsPerTurn.present) {
    const value = maxStepsPerTurn.value;
    if (typeof value !== "number" || !Number.isFinite(value) || value < 1) {
      throw new Error("maxStepsPerTurn 必须是不小于 1 的整数");
    }
    const clamped = Math.min(64, Math.max(1, Math.trunc(value)));
    if (clamped !== rust.max_steps_per_turn) {
      ensureNext().max_steps_per_turn = clamped;
      changedFields.push("max_steps_per_turn");
    }
  }

  return { nextRust: next, changedFields };
}

export function mapRustProviderProtocolToApiType(
  protocol: RustProviderProtocol,
): "anthropic-messages" | "openai-chat-completions" {
  return protocol === "anthropic" ? "anthropic-messages" : "openai-chat-completions";
}

export function mapApiTypeToRustProtocol(
  apiType: unknown,
  fallback: RustProviderProtocol = "openai_compatible",
): RustProviderProtocol {
  if (apiType === "anthropic-messages") return "anthropic";
  if (apiType === "openai-chat-completions" || apiType === "openai-responses") {
    return "openai_compatible";
  }
  return fallback;
}

export function templateIdForProtocol(protocol: RustProviderProtocol): string {
  return protocol === "anthropic" ? WITCODE_ANTHROPIC_TEMPLATE_ID : WITCODE_OPENAI_TEMPLATE_ID;
}

export interface SyntheticProviderDraft {
  providerName: string;
  protocol: RustProviderProtocol;
  baseUrl: string;
  modelId: string;
  contextWindow: number;
  maxOutputTokens: number;
  apiKey?: string;
}

export function createDefaultSyntheticDraft(): SyntheticProviderDraft {
  return {
    providerName: "WitCode",
    protocol: "openai_compatible",
    baseUrl: "",
    modelId: WITCODE_DEFAULT_MODEL_ID,
    contextWindow: DEFAULT_CONTEXT_WINDOW,
    maxOutputTokens: DEFAULT_MAX_OUTPUT_TOKENS,
  };
}

export interface WitCodeProviderModel {
  providerId: string;
  providerName: string;
  templateId: string;
  protocol: RustProviderProtocol;
  baseUrl: string;
  modelId: string;
  contextWindow: number;
  maxOutputTokens: number;
  maxInputTokens?: number;
  configured: boolean;
  synthetic: boolean;
}

function normalizePositiveInt(value: unknown, fallback: number): number {
  if (typeof value === "number" && Number.isFinite(value) && value > 0) {
    return Math.max(1, Math.trunc(value));
  }
  return fallback;
}

function normalizeMaxOutputTokens(
  value: unknown,
  contextWindow: number,
  fallback = DEFAULT_MAX_OUTPUT_TOKENS,
): number {
  const maxOutput = normalizePositiveInt(value, fallback);
  return Math.min(contextWindow, maxOutput);
}

/**
 * 从 Rust SettingsView 派生 canonical provider/model 列表。
 * 当未配置任何 Provider 时返回一个仅用于界面门禁与模型选择器可见性的合成默认 Provider；
 * 它不可执行（executable=false），实际发送由后端拒绝未配置 Provider 的错误。
 */
export function buildProviderModels(
  rust: RustSettingsView,
  syntheticDraft?: SyntheticProviderDraft | null,
): WitCodeProviderModel[] {
  if (rust.providers.length > 0) {
    const configuredSet = new Set(rust.configured_providers);
    return rust.providers.map((provider) => {
      const contextWindow = normalizePositiveInt(
        provider.context_window,
        DEFAULT_CONTEXT_WINDOW,
      );
      const maxOutputTokens = normalizeMaxOutputTokens(
        provider.max_output_tokens,
        contextWindow,
      );
      const maxInputTokens = normalizePositiveInt(
        provider.max_input_tokens,
        Math.min(contextWindow, DEFAULT_CONTEXT_WINDOW),
      );
      const protocol: RustProviderProtocol =
        provider.protocol === "anthropic" ? "anthropic" : "openai_compatible";
      return {
        providerId: provider.id,
        providerName: provider.display_name.trim() || provider.id,
        templateId: templateIdForProtocol(protocol),
        protocol,
        baseUrl: provider.base_url,
        modelId: provider.model.trim() || WITCODE_DEFAULT_MODEL_ID,
        contextWindow,
        maxOutputTokens,
        maxInputTokens: Math.min(maxInputTokens, contextWindow),
        configured: configuredSet.has(provider.id),
        synthetic: false,
      };
    });
  }

  const draft = syntheticDraft ?? createDefaultSyntheticDraft();
  const contextWindow = normalizePositiveInt(draft.contextWindow, DEFAULT_CONTEXT_WINDOW);
  const protocol: RustProviderProtocol =
    draft.protocol === "anthropic" ? "anthropic" : "openai_compatible";
  return [
    {
      providerId: WITCODE_DEFAULT_PROVIDER_ID,
      providerName: draft.providerName.trim() || "WitCode",
      templateId: templateIdForProtocol(protocol),
      protocol,
      baseUrl: draft.baseUrl.trim(),
      modelId: draft.modelId.trim() || WITCODE_DEFAULT_MODEL_ID,
      contextWindow,
      maxOutputTokens: normalizeMaxOutputTokens(draft.maxOutputTokens, contextWindow),
      configured: false,
      synthetic: true,
    },
  ];
}

/** 构造完整合法的 ZCode ModelConfigObject（供 RegistryModelConfigObject 和编辑表单使用）。 */
export function buildModelConfig(model: WitCodeProviderModel): RegistryModelConfigObject {
  const contextWindow = normalizePositiveInt(model.contextWindow, DEFAULT_CONTEXT_WINDOW);
  const maxOutputTokens = normalizeMaxOutputTokens(model.maxOutputTokens, contextWindow);
  return {
    enabled: true,
    properties: {
      requiresMfjsToolSchema: false,
      contextWindow,
      inputFormat: {
        supportsText: true,
        supportsImage: false,
        supportsVideo: false,
        supportsAudio: false,
        supportsPdf: false,
      },
      outputFormat: { supportsText: true },
      supportsToolCall: true,
      supportsJsonSchemaOutput: false,
      supportsNativeWebSearch: false,
      supportsMidConversationSystem: false,
    },
    optionSpecs: {
      reasoningLevel: {
        values: [REASONING_LEVEL_DISABLED],
        map: "{}",
      },
      maxOutputTokens: {
        max: maxOutputTokens,
        map: '{"max_tokens":maxOutputTokens}',
      },
    },
  };
}

export function buildProviderConfigObject(
  model: WitCodeProviderModel,
  options?: { includeApiKey?: boolean },
): ProviderConfigObject {
  const apiType = mapRustProviderProtocolToApiType(model.protocol);
  const baseUrl = model.baseUrl.trim();
  const api: Record<string, unknown> = { type: apiType };
  if (baseUrl && isValidHttpUrl(baseUrl)) {
    api.baseUrl = baseUrl;
  }
  const access: Record<string, unknown> = { type: "api-key" };
  if (options?.includeApiKey && model.configured) {
    access.apiKey = MASKED_API_KEY;
  }
  return {
    group: "standard-personal",
    api,
    access,
  } as ProviderConfigObject;
}

export function buildProviderTemplates(): ProviderSettingsTemplateView[] {
  return [
    {
      templateId: WITCODE_OPENAI_TEMPLATE_ID,
      templateNameMap: {
        "zh-CN": "WitCode OpenAI 兼容",
        "en-US": "WitCode OpenAI Compatible",
      },
      config: {
        group: "standard-personal",
        api: { type: "openai-chat-completions", baseUrl: "https://api.openai.com" },
        access: { type: "api-key", apiKeyManagementUrl: null },
      } as ProviderConfigObject,
    },
    {
      templateId: WITCODE_ANTHROPIC_TEMPLATE_ID,
      templateNameMap: {
        "zh-CN": "WitCode Anthropic",
        "en-US": "WitCode Anthropic",
      },
      config: {
        group: "standard-personal",
        api: { type: "anthropic-messages", baseUrl: "https://api.anthropic.com" },
        access: { type: "api-key", apiKeyManagementUrl: null },
      } as ProviderConfigObject,
    },
  ];
}

export function reasoningLevelsForModel(model: WitCodeProviderModel): string[] {
  const values = buildModelConfig(model).optionSpecs.reasoningLevel.values as readonly string[];
  return [...values];
}

export function resolvePreferredSelection(
  models: readonly WitCodeProviderModel[],
  activeProviderId?: string | null,
): ModelSelection | undefined {
  if (models.length === 0) return undefined;
  const active = activeProviderId
    ? models.find((model) => model.providerId === activeProviderId)
    : undefined;
  const target = active ?? models[0]!;
  const values = reasoningLevelsForModel(target);
  const reasoningLevel = values[values.length - 1];
  if (!reasoningLevel) return undefined;
  return {
    providerId: target.providerId,
    modelId: target.modelId,
    options: { reasoningLevel },
  };
}

export function resolveSelectionIssue(
  models: readonly WitCodeProviderModel[],
  selection: ModelSelection,
): {
  effectiveSelection: ModelSelection | null;
  selectionIssue?:
    | "provider-not-found"
    | "model-not-found"
    | "reasoning-level-missing"
    | "reasoning-level-not-supported";
} {
  const provider = models.find((model) => model.providerId === selection.providerId);
  if (!provider) {
    return { effectiveSelection: null, selectionIssue: "provider-not-found" };
  }
  if (provider.modelId !== selection.modelId) {
    return { effectiveSelection: null, selectionIssue: "model-not-found" };
  }
  const values = reasoningLevelsForModel(provider);
  const reasoningLevel = selection.options?.reasoningLevel;
  if (reasoningLevel === undefined) {
    return {
      effectiveSelection: { providerId: selection.providerId, modelId: selection.modelId },
      selectionIssue: "reasoning-level-missing",
    };
  }
  if (!values.includes(reasoningLevel)) {
    return {
      effectiveSelection: { providerId: selection.providerId, modelId: selection.modelId },
      selectionIssue: "reasoning-level-not-supported",
    };
  }
  return {
    effectiveSelection: {
      providerId: selection.providerId,
      modelId: selection.modelId,
      options: { ...selection.options, reasoningLevel },
    },
  };
}

export function buildModelSelectionView(
  models: readonly WitCodeProviderModel[],
  activeProviderId: string | null | undefined,
  revision: number,
  input?: ModelSelectionViewInput | null,
): ModelSelectionView {
  const providers = models.map((model) => ({
    providerId: model.providerId,
    providerName: model.providerName,
    templateId: model.templateId,
    config: buildProviderConfigObject(model, { includeApiKey: false }),
    models: [
      {
        modelId: model.modelId,
        config: buildModelConfig(model),
      },
    ],
  }));
  const preferredSelection = resolvePreferredSelection(models, activeProviderId);
  let resolved: ReturnType<typeof resolveSelectionIssue> | undefined;
  if (input) {
    resolved = input.selection
      ? resolveSelectionIssue(models, input.selection)
      : { effectiveSelection: null, selectionIssue: "provider-not-found" };
  }
  const view: ModelSelectionView = {
    revision,
    providers,
    ...(preferredSelection ? { preferredSelection } : {}),
    ...(resolved
      ? {
          effectiveSelection: resolved.effectiveSelection,
          ...(resolved.selectionIssue ? { selectionIssue: resolved.selectionIssue } : {}),
        }
      : {}),
  };
  // selection === null 在 ZCode 语义里是 selection-missing；补上该字段。
  if (input && input.selection === null) {
    return {
      ...view,
      effectiveSelection: null,
      selectionIssue: "selection-missing" as ModelSelectionView["selectionIssue"],
    };
  }
  return view;
}

export function buildProviderSettingsView(
  models: readonly WitCodeProviderModel[],
  revision: number,
): ProviderSettingsView {
  const providers = models.map((model) => {
    const effectiveConfig = buildProviderConfigObject(model, { includeApiKey: true });
    const personalConfig = buildProviderConfigObject(model, { includeApiKey: false });
    const modelConfig = buildModelConfig(model);
    const executable = !model.synthetic;
    return {
      providerName: model.providerName,
      templateId: model.templateId,
      enabled: true,
      providerId: model.providerId,
      executable,
      personalConfig,
      effectiveConfig,
      issues: [],
      models: [
        {
          kind: "candidate" as const,
          modelId: model.modelId,
          builtin: false,
          effectiveBuiltinConfig: modelConfig,
          effectiveConfig: modelConfig,
          enabled: true,
          executable,
          selectable: executable,
          issues: [],
        },
      ],
    };
  });
  return {
    revision,
    providerTemplates: buildProviderTemplates(),
    providerOrder: models.map((model) => model.providerId),
    providers,
  };
}

export function createRustProviderConfig(params: {
  id: string;
  displayName: string;
  protocol: RustProviderProtocol;
  baseUrl: string;
  model: string;
  contextWindow?: number;
  maxOutputTokens?: number;
}): RustProviderConfig {
  const contextWindow = normalizePositiveInt(params.contextWindow, DEFAULT_CONTEXT_WINDOW);
  const maxOutputTokens = normalizeMaxOutputTokens(params.maxOutputTokens, contextWindow);
  return {
    id: params.id,
    display_name: params.displayName.trim() || params.id,
    protocol: params.protocol,
    base_url: params.baseUrl.trim(),
    model: params.model.trim(),
    context_window: contextWindow,
    max_input_tokens: contextWindow,
    max_output_tokens: maxOutputTokens,
    cost_class: "standard",
    request_timeout_secs: 120,
    stream_idle_timeout_secs: 120,
    pricing: {
      input_per_mtok: 0,
      cached_input_per_mtok: 0,
      cache_write_per_mtok: 0,
      output_per_mtok: 0,
      currency: "USD",
      version: "user-v1",
    },
  };
}

export function extractContextWindowFromModelConfig(
  config: unknown,
  fallback?: number,
): number | undefined {
  if (!config || typeof config !== "object") return fallback;
  const record = config as {
    properties?: { contextWindow?: unknown };
  };
  const raw = record.properties?.contextWindow;
  if (typeof raw === "number" && Number.isFinite(raw) && raw > 0) {
    return Math.trunc(raw);
  }
  return fallback;
}

export function extractMaxOutputTokensFromModelConfig(
  config: unknown,
  fallback?: number,
): number | undefined {
  if (!config || typeof config !== "object") return fallback;
  const record = config as {
    optionSpecs?: { maxOutputTokens?: { max?: unknown } };
  };
  const raw = record.optionSpecs?.maxOutputTokens?.max;
  if (typeof raw === "number" && Number.isFinite(raw) && raw > 0) {
    return Math.trunc(raw);
  }
  return fallback;
}

export function computeEffectiveModelConfig(
  baseConfig: RegistryModelConfigObject,
  personalConfig: unknown,
): RegistryModelConfigObject {
  if (!personalConfig || typeof personalConfig !== "object") return baseConfig;
  const overlay = personalConfig as Record<string, unknown>;
  const properties =
    overlay.properties && typeof overlay.properties === "object"
      ? (overlay.properties as Record<string, unknown>)
      : null;
  const optionSpecs =
    overlay.optionSpecs && typeof overlay.optionSpecs === "object"
      ? (overlay.optionSpecs as Record<string, unknown>)
      : null;
  const merged: Record<string, unknown> = {
    ...baseConfig,
    ...overlay,
    enabled: typeof overlay.enabled === "boolean" ? overlay.enabled : baseConfig.enabled,
    properties: properties
      ? {
          ...baseConfig.properties,
          ...properties,
          inputFormat:
            properties.inputFormat && typeof properties.inputFormat === "object"
              ? { ...baseConfig.properties.inputFormat, ...(properties.inputFormat as object) }
              : baseConfig.properties.inputFormat,
          outputFormat:
            properties.outputFormat && typeof properties.outputFormat === "object"
              ? { ...baseConfig.properties.outputFormat, ...(properties.outputFormat as object) }
              : baseConfig.properties.outputFormat,
        }
      : baseConfig.properties,
    optionSpecs: optionSpecs
      ? {
          ...baseConfig.optionSpecs,
          ...optionSpecs,
          reasoningLevel:
            optionSpecs.reasoningLevel && typeof optionSpecs.reasoningLevel === "object"
              ? { ...baseConfig.optionSpecs.reasoningLevel, ...(optionSpecs.reasoningLevel as object) }
              : baseConfig.optionSpecs.reasoningLevel,
          maxOutputTokens:
            optionSpecs.maxOutputTokens && typeof optionSpecs.maxOutputTokens === "object"
              ? { ...baseConfig.optionSpecs.maxOutputTokens, ...(optionSpecs.maxOutputTokens as object) }
              : baseConfig.optionSpecs.maxOutputTokens,
        }
      : baseConfig.optionSpecs,
  };
  return merged as RegistryModelConfigObject;
}

// ---- 任务与项目映射 ----

export function isEmptyDraftSession(session: RustSessionSummary): boolean {
  if (session.lastSeq <= 1) return true;
  const title = session.title.trim();
  // Rust 空会话标题固定为“新会话”；若没有消息且不在运行中也视为草稿。
  if ((title === "新会话" || title.length === 0) && !session.running) {
    return true;
  }
  return false;
}

export interface TaskOverride {
  title?: string;
  titleOverridden?: boolean;
  pinned?: boolean;
  archived?: boolean;
  deleted?: boolean;
  unreadAt?: number;
  deletedAt?: number;
}

export interface TaskMetaContext {
  activeProvider?: string | null;
  workspacePath?: string;
  projectId?: string | null;
  overrides?: TaskOverride;
  nowMs: number;
}

function toTaskProvider(
  activeProvider: string | null | undefined,
): ZCodeTaskMeta["provider"] | undefined {
  // ZCodeTaskMeta.provider 的类型是闭集 ZCodeProvider（当前仅 "glm"）。
  // 对于非 glm 的 WitCode provider id 不强行伪造，交由界面使用当前模型选择。
  return activeProvider === "glm" ? "glm" : undefined;
}

export function buildTaskMeta(
  session: RustSessionSummary,
  context: TaskMetaContext,
): ZCodeTaskMeta {
  const override = context.overrides;
  const createdAt = parseSessionTimestamp(session.createdAt, context.nowMs);
  const updatedAt = parseSessionTimestamp(session.updatedAt, createdAt);
  const workspacePath =
    session.workspace.trim() || (context.workspacePath ? context.workspacePath.trim() : "");
  const title = override?.title !== undefined
    ? override.title
    : session.title.trim() || "新会话";
  const provider = toTaskProvider(context.activeProvider);
  const meta: ZCodeTaskMeta = {
    taskId: session.id,
    traceId: session.id,
    title,
    ...(override?.titleOverridden ? { titleOverridden: true } : {}),
    workspacePath,
    createdAt,
    updatedAt,
    mode: "default",
    ...(provider ? { provider } : {}),
    ...(session.running ? { status: "running" as const } : {}),
    ...(override?.unreadAt !== undefined ? { unreadAt: override.unreadAt } : {}),
  };
  return meta;
}

export function parseSessionTimestamp(value: string, fallbackMs: number): number {
  if (value) {
    const numeric = Number(value);
    if (!Number.isFinite(numeric) || !/^-?\d+(?:\.\d+)?$/.test(value.trim())) {
      const parsed = Date.parse(value);
      if (Number.isFinite(parsed) && parsed > 0) return parsed;
    } else if (numeric > 0) {
      return Math.trunc(numeric);
    }
  }
  return fallbackMs;
}

export function projectIdForWorkspace(workspacePath: string): string {
  // 与 Rust 相同的 FNV-1a 64 位哈希思路，生成稳定的本地项目 id。
  const normalized = workspacePath.trim();
  if (!normalized) return "witcode-workspace";
  let hash = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  const bytes = new TextEncoder().encode(normalized);
  for (const byte of bytes) {
    hash ^= BigInt(byte);
    hash = (hash * prime) & mask;
  }
  return `witcode-${hash.toString(16).padStart(16, "0")}`;
}

export function projectNameForWorkspace(workspacePath: string): string {
  const trimmed = workspacePath.trim().replace(/[\\/]+$/, "");
  if (!trimmed) return "WitCode";
  const parts = trimmed.split(/[\\/]/).filter((part) => part.length > 0);
  return parts[parts.length - 1] || trimmed || "WitCode";
}

export function buildVirtualProject(params: {
  workspacePath: string;
  nowMs: number;
  name?: string;
  id?: string;
  pinned?: boolean;
}): VirtualProject {
  const workspacePath = params.workspacePath.trim();
  const customName = params.name?.trim();
  return {
    id: params.id ?? projectIdForWorkspace(workspacePath),
    hostId: "local",
    name: customName || projectNameForWorkspace(workspacePath),
    nameOverridden: Boolean(customName),
    roots: [{ rootPath: workspacePath, position: 0, isPrimary: true }],
    position: 0,
    pinned: params.pinned ?? false,
    deleted: false,
    createdAt: params.nowMs,
    updatedAt: params.nowMs,
  };
}

export interface ProjectTreeBuildInput {
  workspacePath: string;
  sessions: readonly RustSessionSummary[];
  overrides?: ReadonlyMap<string, TaskOverride>;
  activeProvider?: string | null;
  nowMs: number;
  includeDeletedTasks?: boolean;
  deletedTasks?: ReadonlyArray<{ workspacePath: string; taskId: string; hostId?: string }>;
}

export function buildProjectTree(input: ProjectTreeBuildInput): ProjectTree {
  const workspacePath = input.workspacePath.trim();
  const project = workspacePath
    ? buildVirtualProject({ workspacePath, nowMs: input.nowMs })
    : null;
  const projectId = project?.id ?? null;
  const tasks: ProjectTask[] = [];
  for (const session of input.sessions) {
    const override = input.overrides?.get(session.id);
    if (isEmptyDraftSession(session)) continue;
    if (override?.deleted) continue;
    const meta = buildTaskMeta(session, {
      activeProvider: input.activeProvider,
      workspacePath,
      nowMs: input.nowMs,
      overrides: override,
    });
    tasks.push({
      ...meta,
      projectId,
      hostId: "local",
      pinned: override?.pinned === true,
      archived: override?.archived === true,
    });
  }
  const tree: ProjectTree = {
    projects: project ? [project] : [],
    tasks,
  };
  if (input.includeDeletedTasks) {
    const deleted: Array<{ workspacePath: string; taskId: string; hostId: string }> = [];
    for (const session of input.sessions) {
      const override = input.overrides?.get(session.id);
      if (!override?.deleted) continue;
      deleted.push({
        workspacePath: session.workspace.trim() || workspacePath,
        taskId: session.id,
        hostId: "local",
      });
    }
    if (input.deletedTasks) {
      for (const item of input.deletedTasks) {
        deleted.push({
          workspacePath: item.workspacePath,
          taskId: item.taskId,
          hostId: item.hostId ?? "local",
        });
      }
    }
    tree.deletedTasks = deleted;
  }
  return tree;
}

export interface TaskListCandidate {
  meta: ZCodeTaskMeta;
  pinned: boolean;
  archived: boolean;
}

function workspaceScopeKey(scope: { workspacePath: string; workspaceIdentity?: string }): string {
  const identity = scope.workspaceIdentity?.trim();
  return identity && identity.length > 0 ? identity : scope.workspacePath.trim();
}

function taskWorkspaceKey(meta: ZCodeTaskMeta): string {
  const identity = meta.workspaceIdentity?.trim();
  return identity && identity.length > 0 ? identity : meta.workspacePath.trim();
}

/** 按 ZCode tasks-index 的真实语义过滤/排序/分页任务列表。 */
export function queryTaskList(
  candidates: readonly TaskListCandidate[],
  query: ZCodeTaskListQuery,
): ZCodeTaskListResult {
  let scoped = [...candidates];

  if (query.workspaceScopes !== "host") {
    const scopes = query.workspaceScopes ?? [];
    if (scopes.length === 0) {
      return { items: [], total: 0, hasMore: false };
    }
    const keys = new Set(scopes.map(workspaceScopeKey));
    scoped = scoped.filter((candidate) => keys.has(taskWorkspaceKey(candidate.meta)));
  }

  if (query.taskIds !== undefined) {
    const ids = new Set(query.taskIds);
    if (ids.size === 0) {
      return { items: [], total: 0, hasMore: false };
    }
    scoped = scoped.filter((candidate) => ids.has(candidate.meta.taskId));
  }

  scoped = scoped.filter((candidate) => {
    if (query.kind === "pinned") {
      return candidate.pinned && !candidate.archived;
    }
    if (query.kind === "archived") {
      return candidate.archived;
    }
    if (query.kind !== "all") {
      return !candidate.pinned && !candidate.archived;
    }
    return true;
  });

  const search = query.search?.trim().toLowerCase();
  if (search) {
    scoped = scoped.filter((candidate) =>
      candidate.meta.title.toLowerCase().includes(search),
    );
  }

  scoped.sort((left, right) => {
    const leftValue = query.sortBy === "created" ? left.meta.createdAt : left.meta.updatedAt;
    const rightValue = query.sortBy === "created" ? right.meta.createdAt : right.meta.updatedAt;
    if (leftValue !== rightValue) return rightValue - leftValue;
    return right.meta.taskId.localeCompare(left.meta.taskId);
  });

  const total = scoped.length;
  let items = scoped;
  if (typeof query.limit === "number" && Number.isFinite(query.limit)) {
    const limit = Math.max(0, Math.trunc(query.limit));
    if (total > limit) items = scoped.slice(0, limit);
  }
  return {
    items: items.map((candidate) => ({ ...candidate.meta })),
    total,
    hasMore: total > items.length,
  };
}

// 让未使用的类型导入在类型层面参与检查（SavePersonalModelDraftInput 由 providerRegistry 使用）。
export type { SavePersonalModelDraftInput };
