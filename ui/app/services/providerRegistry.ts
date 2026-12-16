import type {
  ModelConfigObject,
  ModelConfigResolution,
  ModelSelectionView,
  ModelSelectionViewInput,
  ProviderConfigObject,
  ProviderSettingsCreationResult,
  ProviderSettingsView,
} from "@zcode/provider";
import type { IServiceAccessor, ModelSelectionView as ServiceModelSelectionView } from "@zcode/services";
import type { ModelConnectivityResult } from "@zcode/shared";
import { createEventEmitter } from "../shared/events.js";
import { formatInvokeError, type InvokeFn } from "../shared/tauri.js";
import {
  DEFAULT_CONTEXT_WINDOW,
  DEFAULT_MAX_OUTPUT_TOKENS,
  MASKED_API_KEY,
  WITCODE_DEFAULT_MODEL_ID,
  WITCODE_DEFAULT_PROVIDER_ID,
  WITCODE_OPENAI_TEMPLATE_ID,
  buildModelConfig,
  buildModelSelectionView,
  buildProviderModels,
  buildProviderSettingsView,
  buildProviderTemplates,
  computeEffectiveModelConfig,
  createDefaultSyntheticDraft,
  createRustProviderConfig,
  extractContextWindowFromModelConfig,
  extractMaxOutputTokensFromModelConfig,
  isValidHttpUrl,
  mapApiTypeToRustProtocol,
  templateIdForProtocol,
  type SyntheticProviderDraft,
  type WitCodeProviderModel,
} from "./mapping.js";
import { stripSettingsView, type RustProviderConfig, type RustSettingsView } from "./rust.js";
import type { SettingsStore } from "./settingsStore.js";

type ProviderSettingsService = IServiceAccessor["providerSettingsService"];
type ModelSelectionService = IServiceAccessor["modelSelectionService"];
type OverlayMetadata = Parameters<ProviderSettingsService["savePersonalProviderOverlay"]>[2];
type CreateProviderInput = Parameters<ProviderSettingsService["createPersonalProvider"]>[0];

export interface ProviderRegistryDeps {
  invoke: InvokeFn;
  settingsStore: SettingsStore;
  randomId: () => string;
}

export interface ProviderRegistry {
  readonly providerSettingsService: ProviderSettingsService;
  readonly modelSelectionService: ModelSelectionService;
}

const SECRETS_SETUP_GUIDANCE = "请先在 设置 → WitCode → 密钥库 初始化并解锁";

/** 密钥库未初始化/未解锁导致 API Key 保存失败时，追加可操作指引；其余错误保持原文。 */
function appendSecretsSetupGuidance(error: unknown): string {
  const message = formatInvokeError(error);
  const secretsRelated =
    /(密钥库|secrets)/i.test(message) &&
    /(未解锁|未初始化|locked|not initialized)/i.test(message);
  if (!secretsRelated || message.includes(SECRETS_SETUP_GUIDANCE)) {
    return message;
  }
  return `${message}；${SECRETS_SETUP_GUIDANCE}`;
}

function readApiType(config: ProviderConfigObject | null | undefined): string | undefined {
  if (!config || typeof config !== "object") return undefined;
  const api = (config as { api?: unknown }).api;
  if (!api || typeof api !== "object") return undefined;
  const type = (api as { type?: unknown }).type;
  return typeof type === "string" ? type : undefined;
}

function readBaseUrlField(
  config: ProviderConfigObject | null | undefined,
): { present: boolean; value?: string | null; raw?: unknown } {
  if (!config || typeof config !== "object") return { present: false };
  const api = (config as { api?: unknown }).api;
  if (!api || typeof api !== "object") return { present: false };
  if (!Object.prototype.hasOwnProperty.call(api, "baseUrl")) return { present: false };
  const raw = (api as { baseUrl?: unknown }).baseUrl;
  if (raw === null || raw === undefined) return { present: true, value: null, raw };
  if (typeof raw !== "string") return { present: true, value: undefined, raw };
  return { present: true, value: raw.trim(), raw };
}

function readApiKeyField(
  config: ProviderConfigObject | null | undefined,
): { present: boolean; value?: string | null } {
  if (!config || typeof config !== "object") return { present: false };
  const access = (config as { access?: unknown }).access;
  if (!access || typeof access !== "object") return { present: false };
  if (!Object.prototype.hasOwnProperty.call(access, "apiKey")) return { present: false };
  const raw = (access as { apiKey?: unknown }).apiKey;
  if (raw === null || raw === undefined) return { present: true, value: null };
  if (typeof raw !== "string") return { present: true, value: "" };
  return { present: true, value: raw };
}

export function createProviderRegistry(deps: ProviderRegistryDeps): ProviderRegistry {
  const { invoke, settingsStore, randomId } = deps;
  const modelListeners = createEventEmitter<ModelSelectionView>();
  const providerListeners = createEventEmitter<ProviderSettingsView>();

  let revision = 0;
  let models: WitCodeProviderModel[] = [];
  let activeProviderId: string | null = null;
  let lastRustView: RustSettingsView | null = null;
  let lastSignature: string | null = null;
  let syntheticDraft: SyntheticProviderDraft = createDefaultSyntheticDraft();

  function buildModelsFromRust(rust: RustSettingsView): WitCodeProviderModel[] {
    if (rust.providers.length > 0) {
      return buildProviderModels(rust);
    }
    return buildProviderModels(rust, syntheticDraft);
  }

  function syncFromRust(
    rust: RustSettingsView,
    options?: { forceBump?: boolean; bumpOnChange?: boolean },
  ): void {
    lastRustView = rust;
    const nextModels = buildModelsFromRust(rust);
    const signature = JSON.stringify({
      models: nextModels,
      activeProvider: rust.active_provider,
    });
    const changed = signature !== lastSignature;
    if (revision === 0) {
      revision = 1;
    } else if (options?.forceBump || (options?.bumpOnChange !== false && changed)) {
      revision += 1;
    }
    models = nextModels;
    activeProviderId = rust.active_provider;
    lastSignature = signature;
  }

  function buildViews(): {
    modelSelectionView: ModelSelectionView;
    providerSettingsView: ProviderSettingsView;
  } {
    return {
      modelSelectionView: buildModelSelectionView(models, activeProviderId, revision),
      providerSettingsView: buildProviderSettingsView(models, revision),
    };
  }

  function emitAll(): void {
    if (lastSignature === null && models.length === 0) return;
    const views = buildViews();
    modelListeners.emit(views.modelSelectionView);
    providerListeners.emit(views.providerSettingsView);
  }

  function bumpLocalDraft(rust: RustSettingsView): ProviderSettingsView {
    syncFromRust(rust, { forceBump: true });
    emitAll();
    return buildProviderSettingsView(models, revision);
  }

  async function ensureSynced(): Promise<void> {
    const rust = await settingsStore.getRustView();
    syncFromRust(rust, { bumpOnChange: true });
  }

  async function refreshFromBackendAndEmit(): Promise<void> {
    const rust = await settingsStore.refreshRustView();
    syncFromRust(rust, { forceBump: true });
    emitAll();
  }

  // Rust settings_save 成功后同步刷新两套视图并通知订阅者（包括 settingService.update 触发的保存）。
  settingsStore.onRustSettingsSaved((rust) => {
    syncFromRust(rust, { forceBump: true });
    emitAll();
  });

  function generateProviderId(rust: RustSettingsView): string {
    const taken = new Set(rust.providers.map((provider) => provider.id));
    taken.add(WITCODE_DEFAULT_PROVIDER_ID);
    const rawSuffix = randomId().toLowerCase().replace(/[^a-z0-9]/g, "");
    const suffix = (rawSuffix || "provider").slice(0, 12);
    let candidate = `witcode-${suffix}`.slice(0, 40);
    let counter = 1;
    while (taken.has(candidate)) {
      candidate = `witcode-${suffix.slice(0, 30)}-${counter}`.slice(0, 40);
      counter += 1;
    }
    return candidate;
  }

  function currentProviderView(): ProviderSettingsView {
    return buildProviderSettingsView(models, revision);
  }

  async function persistProviderUpdate(
    rust: RustSettingsView,
    nextProviders: RustProviderConfig[],
    options?: { nextActiveProvider?: string | null },
  ): Promise<ProviderSettingsView> {
    let active = options?.nextActiveProvider !== undefined
      ? options.nextActiveProvider
      : rust.active_provider;
    if (active && !nextProviders.some((provider) => provider.id === active)) {
      active = nextProviders[0]?.id ?? null;
    }
    if (!active && nextProviders.length > 0) {
      active = nextProviders[0]!.id;
    }
    const nextSettings = {
      ...stripSettingsView(rust),
      providers: nextProviders,
      active_provider: active,
    };
    await settingsStore.saveRustSettings(nextSettings);
    return currentProviderView();
  }

  async function setProviderSecret(providerId: string, apiKey: string): Promise<void> {
    try {
      await invoke("secrets_set_api_key", { providerId, apiKey });
    } catch (error) {
      throw new Error(`保存供应商 API Key 失败：${appendSecretsSetupGuidance(error)}`);
    }
  }

  async function clearProviderSecret(providerId: string): Promise<void> {
    try {
      await invoke("secrets_clear_api_key", { providerId });
    } catch (error) {
      throw new Error(`清除供应商 API Key 失败：${appendSecretsSetupGuidance(error)}`);
    }
  }

  async function createPersonalProvider(
    input?: CreateProviderInput,
  ): Promise<ProviderSettingsCreationResult> {
    const rust = await settingsStore.getRustView();
    const templates = buildProviderTemplates();
    const templateId = input?.templateId?.trim() || WITCODE_OPENAI_TEMPLATE_ID;
    const template = templates.find((item) => item.templateId === templateId);
    if (!template) {
      throw new Error(`未知的供应商模板：${templateId}`);
    }

    const initialConfig = input?.initialConfig;
    const templateProtocol = mapApiTypeToRustProtocol(
      readApiType(template.config),
      "openai_compatible",
    );
    const protocol = mapApiTypeToRustProtocol(
      readApiType(initialConfig),
      templateProtocol,
    );

    const templateBaseUrl = readBaseUrlField(template.config).value ?? "";
    const initialBase = readBaseUrlField(initialConfig);
    let baseUrl = templateBaseUrl;
    if (initialBase.present) {
      const value = (initialBase.value ?? "").trim();
      if (value) {
        if (!isValidHttpUrl(value)) {
          throw new Error("Base URL 必须是有效的 http:// 或 https:// 地址");
        }
        baseUrl = value;
      }
    }
    if (!baseUrl || !isValidHttpUrl(baseUrl)) {
      throw new Error("供应商模板缺少有效的 Base URL");
    }

    const locale = input?.locale ?? "zh-CN";
    const displayName =
      input?.providerName?.trim() ||
      template.templateNameMap[locale] ||
      template.templateNameMap["en-US"] ||
      templateId;
    const providerId = generateProviderId(rust);
    const keyField = readApiKeyField(initialConfig);
    const apiKey =
      keyField.present && typeof keyField.value === "string"
        ? keyField.value.trim()
        : "";
    const secretToStore =
      apiKey && apiKey !== MASKED_API_KEY ? apiKey : undefined;

    const newProvider = createRustProviderConfig({
      id: providerId,
      displayName,
      protocol,
      baseUrl,
      model: WITCODE_DEFAULT_MODEL_ID,
    });

    if (secretToStore) {
      await setProviderSecret(providerId, secretToStore);
    }

    try {
      const nextProviders = [...rust.providers, newProvider];
      const nextSettings = {
        ...stripSettingsView(rust),
        providers: nextProviders,
        active_provider: rust.active_provider ?? providerId,
      };
      if (!nextSettings.active_provider) nextSettings.active_provider = providerId;
      await settingsStore.saveRustSettings(nextSettings);
    } catch (error) {
      if (secretToStore) {
        try {
          await invoke("secrets_clear_api_key", { providerId });
        } catch {
          // 回滚密钥失败不覆盖主错误
        }
      }
      throw error;
    }

    syntheticDraft = createDefaultSyntheticDraft();
    return { providerId, view: currentProviderView() };
  }

  async function savePersonalProviderOverlay(
    providerId: string,
    config: ProviderConfigObject,
    metadata?: OverlayMetadata,
  ): Promise<ProviderSettingsView> {
    const rust = await settingsStore.getRustView();
    if (metadata?.enabled === false) {
      throw new Error("WitCode 后端暂不支持在界面停用供应商（enabled=false）");
    }

    const existing = rust.providers.find((provider) => provider.id === providerId);
    const synthetic =
      !existing &&
      rust.providers.length === 0 &&
      providerId === WITCODE_DEFAULT_PROVIDER_ID;
    if (!existing && !synthetic) {
      throw new Error(`未找到供应商：${providerId}`);
    }

    const fallbackProtocol: RustProviderConfig["protocol"] =
      existing?.protocol ??
      (synthetic ? syntheticDraft.protocol : "openai_compatible");
    const apiType = readApiType(config);
    const protocol = apiType ? mapApiTypeToRustProtocol(apiType, fallbackProtocol) : fallbackProtocol;

    const baseField = readBaseUrlField(config);
    let baseUrl: string;
    if (baseField.present) {
      const value = (baseField.value ?? "").trim();
      if (!value) {
        throw new Error("请填写有效的 Base URL（http:// 或 https://）");
      }
      if (!isValidHttpUrl(value)) {
        throw new Error("Base URL 必须是有效的 http:// 或 https:// 地址");
      }
      baseUrl = value;
    } else {
      baseUrl = existing?.base_url ?? (synthetic ? syntheticDraft.baseUrl : "");
      if (baseUrl && !isValidHttpUrl(baseUrl)) {
        throw new Error("Base URL 必须是有效的 http:// 或 https:// 地址");
      }
    }

    let displayName = existing?.display_name ?? (synthetic ? syntheticDraft.providerName : providerId);
    if (metadata?.providerName !== undefined) {
      const trimmed = metadata.providerName?.trim();
      if (trimmed) displayName = trimmed;
    }

    const keyField = readApiKeyField(config);
    let newApiKey: string | undefined;
    let clearApiKey = false;
    if (keyField.present) {
      const raw = keyField.value;
      if (typeof raw === "string") {
        const trimmed = raw.trim();
        if (trimmed === "" || raw === "") {
          clearApiKey = true;
        } else if (trimmed !== MASKED_API_KEY) {
          newApiKey = trimmed;
        }
      } else if (raw === null) {
        // 显式 null 表示不修改（表单未编辑）还是清空？personalConfig 中 null 是 sparse 清除语义，
        // 但对 API Key 只有空字符串才表示清空；null 视为未提供。
      }
    }

    // 合成默认 Provider：仅当填写了合法 Base URL 才落库为真实 Provider；
    // 其余字段编辑留在内存草稿，保持界面可操作但不伪造持久化。
    if (synthetic) {
      if (!baseUrl) {
        syntheticDraft = {
          ...syntheticDraft,
          providerName: displayName,
          protocol,
        };
        if (newApiKey) syntheticDraft.apiKey = newApiKey;
        if (clearApiKey) delete syntheticDraft.apiKey;
        return bumpLocalDraft(rust);
      }

      const effectiveApiKey =
        newApiKey ?? (clearApiKey ? undefined : syntheticDraft.apiKey);
      const newProvider = createRustProviderConfig({
        id: providerId,
        displayName,
        protocol,
        baseUrl,
        model: syntheticDraft.modelId || WITCODE_DEFAULT_MODEL_ID,
        contextWindow: syntheticDraft.contextWindow,
        maxOutputTokens: syntheticDraft.maxOutputTokens,
      });
      if (effectiveApiKey) {
        await setProviderSecret(providerId, effectiveApiKey);
      }
      try {
        const nextSettings = {
          ...stripSettingsView(rust),
          providers: [newProvider],
          active_provider: rust.active_provider ?? providerId,
        };
        await settingsStore.saveRustSettings(nextSettings);
      } catch (error) {
        if (effectiveApiKey) {
          try {
            await invoke("secrets_clear_api_key", { providerId });
          } catch {
            // ignore rollback failure
          }
        }
        throw error;
      }
      syntheticDraft = createDefaultSyntheticDraft();
      return currentProviderView();
    }

    const currentExisting = existing!;
    const nextDisplayName = metadata?.providerName?.trim() || displayName;
    const configChanged =
      currentExisting.display_name !== nextDisplayName ||
      currentExisting.protocol !== protocol ||
      currentExisting.base_url !== baseUrl;

    const originalSettings = stripSettingsView(rust);
    const nextProvider: RustProviderConfig = {
      ...currentExisting,
      display_name: nextDisplayName,
      protocol,
      base_url: baseUrl,
    };

    if (configChanged) {
      const nextProviders = rust.providers.map((provider) =>
        provider.id === providerId ? nextProvider : provider,
      );
      await persistProviderUpdate(rust, nextProviders);
    }

    if (newApiKey || clearApiKey) {
      try {
        if (newApiKey) {
          await setProviderSecret(providerId, newApiKey);
        } else {
          await clearProviderSecret(providerId);
        }
      } catch (error) {
        if (configChanged) {
          try {
            await settingsStore.saveRustSettings(originalSettings);
          } catch {
            // 回滚失败不覆盖主错误
          }
        }
        throw error;
      }
      await refreshFromBackendAndEmit();
      return currentProviderView();
    }

    return currentProviderView();
  }

  async function deletePersonalProvider(providerId: string): Promise<ProviderSettingsView> {
    const rust = await settingsStore.getRustView();
    if (
      rust.providers.length === 0 &&
      providerId === WITCODE_DEFAULT_PROVIDER_ID
    ) {
      syntheticDraft = createDefaultSyntheticDraft();
      return bumpLocalDraft(rust);
    }
    const existing = rust.providers.find((provider) => provider.id === providerId);
    if (!existing) {
      throw new Error(`未找到供应商：${providerId}`);
    }
    const nextProviders = rust.providers.filter((provider) => provider.id !== providerId);
    const nextActive =
      rust.active_provider === providerId
        ? nextProviders[0]?.id ?? null
        : rust.active_provider;
    const view = await persistProviderUpdate(rust, nextProviders, {
      nextActiveProvider: nextActive,
    });
    let cleared = false;
    try {
      await invoke("secrets_clear_api_key", { providerId });
      cleared = true;
    } catch (error) {
      console.warn(
        "[witcode] 删除供应商后清理 API Key 失败：",
        formatInvokeError(error),
      );
    }
    if (cleared) {
      await refreshFromBackendAndEmit();
    }
    return cleared ? currentProviderView() : view;
  }

  async function reorderPersonalProviders(
    providerIds: readonly string[],
  ): Promise<ProviderSettingsView> {
    const rust = await settingsStore.getRustView();
    if (rust.providers.length <= 1) return currentProviderView();
    const byId = new Map(rust.providers.map((provider) => [provider.id, provider]));
    const ordered: RustProviderConfig[] = [];
    const seen = new Set<string>();
    for (const id of providerIds) {
      const provider = byId.get(id);
      if (provider && !seen.has(id)) {
        ordered.push(provider);
        seen.add(id);
      }
    }
    for (const provider of rust.providers) {
      if (!seen.has(provider.id)) ordered.push(provider);
    }
    const unchanged = ordered.every(
      (provider, index) => provider.id === rust.providers[index]?.id,
    );
    if (unchanged) return currentProviderView();
    return persistProviderUpdate(rust, ordered);
  }

  async function reorderPersonalModels(
    providerId: string,
    modelIds: readonly string[],
  ): Promise<ProviderSettingsView> {
    const rust = await settingsStore.getRustView();
    const existing = rust.providers.find((provider) => provider.id === providerId);
    if (!existing) {
      if (
        rust.providers.length === 0 &&
        providerId === WITCODE_DEFAULT_PROVIDER_ID
      ) {
        return bumpLocalDraft(rust);
      }
      throw new Error(`未找到供应商：${providerId}`);
    }
    // 每个 WitCode Provider 仅一个模型；仅当列表包含该模型时视为无可调整顺序。
    if (modelIds.length > 0 && !modelIds.includes(existing.model)) {
      throw new Error(`未找到模型：${modelIds.join(", ")}`);
    }
    return currentProviderView();
  }

  async function addPersonalModel(
    providerId: string,
    modelId: string,
    config: ModelConfigObject,
    _useRecommendedConfig?: boolean,
  ): Promise<ProviderSettingsView> {
    const nextModelId = modelId.trim();
    if (!nextModelId) throw new Error("模型 ID 不能为空");
    const rust = await settingsStore.getRustView();
    const existing = rust.providers.find((provider) => provider.id === providerId);
    if (existing) {
      if (existing.model.trim() === nextModelId) {
        const contextWindow = extractContextWindowFromModelConfig(
          config,
          existing.context_window,
        );
        const maxOutputTokens = extractMaxOutputTokensFromModelConfig(
          config,
          existing.max_output_tokens,
        );
        const normalizedContext = Math.max(
          1,
          Math.trunc(contextWindow ?? DEFAULT_CONTEXT_WINDOW),
        );
        const normalizedMaxOutput = Math.min(
          normalizedContext,
          Math.max(1, Math.trunc(maxOutputTokens ?? DEFAULT_MAX_OUTPUT_TOKENS)),
        );
        const maxInput = Math.min(
          normalizedContext,
          existing.max_input_tokens ?? normalizedContext,
        );
        if (
          existing.context_window === normalizedContext &&
          existing.max_output_tokens === normalizedMaxOutput &&
          existing.max_input_tokens === maxInput
        ) {
          return currentProviderView();
        }
        const nextProvider: RustProviderConfig = {
          ...existing,
          context_window: normalizedContext,
          max_input_tokens: maxInput,
          max_output_tokens: normalizedMaxOutput,
        };
        const nextProviders = rust.providers.map((provider) =>
          provider.id === providerId ? nextProvider : provider,
        );
        return persistProviderUpdate(rust, nextProviders);
      }
      throw new Error(
        `WitCode 后端每个供应商仅支持一个模型：已存在模型「${existing.model}」，请重命名现有模型而不是新增。`,
      );
    }
    if (rust.providers.length === 0 && providerId === WITCODE_DEFAULT_PROVIDER_ID) {
      const contextWindow = extractContextWindowFromModelConfig(
        config,
        syntheticDraft.contextWindow,
      );
      const maxOutputTokens = extractMaxOutputTokensFromModelConfig(
        config,
        syntheticDraft.maxOutputTokens,
      );
      const normalizedContext = Math.max(
        1,
        Math.trunc(contextWindow ?? DEFAULT_CONTEXT_WINDOW),
      );
      syntheticDraft = {
        ...syntheticDraft,
        modelId: nextModelId,
        contextWindow: normalizedContext,
        maxOutputTokens: Math.min(
          normalizedContext,
          Math.max(1, Math.trunc(maxOutputTokens ?? DEFAULT_MAX_OUTPUT_TOKENS)),
        ),
      };
      return bumpLocalDraft(rust);
    }
    throw new Error(`未找到供应商：${providerId}`);
  }

  async function savePersonalModelDraft(
    input: Parameters<ProviderSettingsService["savePersonalModelDraft"]>[0],
  ): Promise<ProviderSettingsView> {
    const nextModelId = input.nextModelId.trim();
    const originalModelId = input.originalModelId.trim();
    if (!nextModelId) throw new Error("模型 ID 不能为空");
    const rust = await settingsStore.getRustView();
    const existing = rust.providers.find((provider) => provider.id === input.providerId);
    const contextWindow = extractContextWindowFromModelConfig(input.personalConfig);
    const maxOutputTokens = extractMaxOutputTokensFromModelConfig(input.personalConfig);

    if (existing) {
      if (existing.model.trim() !== originalModelId) {
        throw new Error(`未找到模型：${input.originalModelId}`);
      }
      const normalizedContext = Math.max(
        1,
        Math.trunc(contextWindow ?? existing.context_window ?? DEFAULT_CONTEXT_WINDOW),
      );
      const normalizedMaxOutput = Math.min(
        normalizedContext,
        Math.max(
          1,
          Math.trunc(
            maxOutputTokens ?? existing.max_output_tokens ?? DEFAULT_MAX_OUTPUT_TOKENS,
          ),
        ),
      );
      const maxInput = Math.min(
        normalizedContext,
        existing.max_input_tokens ?? normalizedContext,
      );
      if (
        existing.model === nextModelId &&
        existing.context_window === normalizedContext &&
        existing.max_output_tokens === normalizedMaxOutput &&
        existing.max_input_tokens === maxInput
      ) {
        return currentProviderView();
      }
      const nextProvider: RustProviderConfig = {
        ...existing,
        model: nextModelId,
        context_window: normalizedContext,
        max_input_tokens: maxInput,
        max_output_tokens: normalizedMaxOutput,
      };
      const nextProviders = rust.providers.map((provider) =>
        provider.id === existing.id ? nextProvider : provider,
      );
      return persistProviderUpdate(rust, nextProviders);
    }

    if (
      rust.providers.length === 0 &&
      input.providerId === WITCODE_DEFAULT_PROVIDER_ID
    ) {
      const normalizedContext = Math.max(
        1,
        Math.trunc(contextWindow ?? syntheticDraft.contextWindow),
      );
      syntheticDraft = {
        ...syntheticDraft,
        modelId: nextModelId,
        contextWindow: normalizedContext,
        maxOutputTokens: Math.min(
          normalizedContext,
          Math.max(
            1,
            Math.trunc(maxOutputTokens ?? syntheticDraft.maxOutputTokens),
          ),
        ),
      };
      return bumpLocalDraft(rust);
    }
    throw new Error(`未找到供应商：${input.providerId}`);
  }

  async function renamePersonalModel(
    providerId: string,
    currentModelId: string,
    nextModelId: string,
  ): Promise<ProviderSettingsView> {
    const next = nextModelId.trim();
    if (!next) throw new Error("模型 ID 不能为空");
    const rust = await settingsStore.getRustView();
    const existing = rust.providers.find((provider) => provider.id === providerId);
    if (existing) {
      if (existing.model.trim() !== currentModelId.trim()) {
        throw new Error(`未找到模型：${currentModelId}`);
      }
      if (existing.model === next) return currentProviderView();
      const nextProvider: RustProviderConfig = { ...existing, model: next };
      const nextProviders = rust.providers.map((provider) =>
        provider.id === providerId ? nextProvider : provider,
      );
      return persistProviderUpdate(rust, nextProviders);
    }
    if (rust.providers.length === 0 && providerId === WITCODE_DEFAULT_PROVIDER_ID) {
      syntheticDraft = { ...syntheticDraft, modelId: next };
      return bumpLocalDraft(rust);
    }
    throw new Error(`未找到供应商：${providerId}`);
  }

  async function deletePersonalModel(
    providerId: string,
    modelId: string,
  ): Promise<ProviderSettingsView> {
    await settingsStore.getRustView();
    void providerId;
    void modelId;
    throw new Error(
      "WitCode 后端要求每个供应商至少保留一个模型，无法删除唯一模型；请直接删除供应商或重命名模型。",
    );
  }

  async function setPersonalModelEnabled(
    providerId: string,
    modelId: string,
    enabled: boolean,
  ): Promise<ProviderSettingsView> {
    const rust = await settingsStore.getRustView();
    const existing = rust.providers.find((provider) => provider.id === providerId);
    if (existing) {
      if (existing.model.trim() !== modelId.trim()) {
        throw new Error(`未找到模型：${modelId}`);
      }
    } else if (
      !(rust.providers.length === 0 && providerId === WITCODE_DEFAULT_PROVIDER_ID)
    ) {
      throw new Error(`未找到供应商：${providerId}`);
    }
    if (enabled) return currentProviderView();
    throw new Error("WitCode 后端暂不支持单独停用模型（enabled=false）");
  }

  async function resolveModelConfig(
    input: Parameters<ProviderSettingsService["resolveModelConfig"]>[0],
  ): Promise<ModelConfigResolution> {
    const rust = await settingsStore.getRustView();
    syncFromRust(rust, { bumpOnChange: true });
    const originalModelId =
      "originalModelId" in input ? input.originalModelId : input.modelId;
    const canonical =
      models.find(
        (model) =>
          model.providerId === input.providerId && model.modelId === originalModelId,
      ) ?? models.find((model) => model.providerId === input.providerId);
    const baseConfig = canonical
      ? buildModelConfig(canonical)
      : buildModelConfig({
          providerId: input.providerId,
          providerName: input.providerId,
          templateId: templateIdForProtocol("openai_compatible"),
          protocol: "openai_compatible",
          baseUrl: "",
          modelId: originalModelId,
          contextWindow: DEFAULT_CONTEXT_WINDOW,
          maxOutputTokens: DEFAULT_MAX_OUTPUT_TOKENS,
          configured: false,
          synthetic: true,
        });
    const personal = "personalConfig" in input ? input.personalConfig : undefined;
    const effectiveConfig = personal
      ? computeEffectiveModelConfig(baseConfig, personal)
      : baseConfig;
    return { inheritedConfig: baseConfig, effectiveConfig, issues: [] };
  }

  async function testModelConnectivity(
    input: Parameters<ProviderSettingsService["testModelConnectivity"]>[0],
  ): Promise<ModelConnectivityResult> {
    await ensureSynced();
    const provider = models.find((model) => model.providerId === input.providerId);
    if (!provider) {
      return {
        success: false,
        error: {
          message: `未找到供应商：${input.providerId}`,
          code: "provider-unavailable",
        },
      };
    }
    if (provider.modelId !== input.modelId) {
      return {
        success: false,
        error: {
          message: `未找到模型：${input.modelId}`,
          code: "model-unavailable",
        },
      };
    }
    if (provider.synthetic) {
      return {
        success: false,
        error: {
          message: "尚未配置可用的 WitCode 模型供应商，请先在设置中填写 Base URL、模型与 API Key",
          code: "provider-unavailable",
        },
      };
    }
    if (!provider.configured) {
      return {
        success: false,
        error: {
          message: `供应商「${provider.providerName}」尚未配置 API Key`,
          code: "provider-unavailable",
        },
      };
    }
    try {
      const raw = await invoke<unknown>("provider_test", {
        providerId: input.providerId,
      });
      const ok =
        typeof raw === "boolean"
          ? raw
          : Boolean(raw && typeof raw === "object" && (raw as { ok?: unknown }).ok === true);
      if (ok) return { success: true };
      const message =
        raw && typeof raw === "object" && typeof (raw as { error?: unknown }).error === "string"
          ? ((raw as { error: string }).error)
          : "供应商连通性测试失败";
      return { success: false, error: { message } };
    } catch (error) {
      return {
        success: false,
        error: { message: formatInvokeError(error) },
      };
    }
  }

  async function refresh(reason: string): Promise<ProviderSettingsView> {
    void reason;
    try {
      const rust = await settingsStore.refreshRustView();
      syncFromRust(rust, { forceBump: true });
    } catch (error) {
      if (!lastRustView) throw error;
      revision += 1;
    }
    emitAll();
    return currentProviderView();
  }

  const providerSettingsService: ProviderSettingsService = {
    onDidChange: providerListeners.event,
    getView: async () => {
      await ensureSynced();
      return currentProviderView();
    },
    refresh,
    createPersonalProvider,
    resolveModelConfig,
    savePersonalProviderOverlay,
    deletePersonalProvider,
    reorderPersonalProviders,
    reorderPersonalModels,
    addPersonalModel,
    renamePersonalModel,
    deletePersonalModel,
    savePersonalModelDraft,
    setPersonalModelEnabled,
    testModelConnectivity,
  };

  const modelSelectionService: ModelSelectionService = {
    onDidChange: modelListeners.event,
    getView: async (input?: ModelSelectionViewInput): Promise<ServiceModelSelectionView> => {
      await ensureSynced();
      return buildModelSelectionView(models, activeProviderId, revision, input);
    },
  };

  return { providerSettingsService, modelSelectionService };
}
