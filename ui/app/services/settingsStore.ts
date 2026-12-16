import type { AppSettings } from "@zcode/shared";
import type { IServiceAccessor } from "@zcode/services";
import { readJsonStorage, writeJsonStorage, type StorageLike } from "../shared/storage.js";
import { formatInvokeError, type InvokeFn } from "../shared/tauri.js";
import {
  MAX_SYSTEM_PROMPT_CHARS,
  ZCODE_PREFS_STORAGE_KEY,
  computeZcodePreferenceChanges,
  mapRustSettingsToAppSettings,
  normalizeStoredZcodePreferences,
  resolveRustSettingsPatch,
  type WitCodeAppSettings,
} from "./mapping.js";
import {
  normalizeRustSettingsView,
  type RustSettings,
  type RustSettingsView,
} from "./rust.js";

const USER_INSTRUCTIONS_PATH = "witcode://settings/system_prompt";

export interface SettingsStoreDeps {
  invoke: InvokeFn;
  storage: StorageLike | null;
  now: () => number;
  workspacePath: string;
}

export interface SettingsStore {
  readonly service: IServiceAccessor["settingService"];
  getWorkspacePath(): string;
  setWorkspacePath(path: string): void;
  /** 读取最新 Rust SettingsView（并发合并；失败时回退缓存，无缓存则抛中文错误）。 */
  getRustView(): Promise<RustSettingsView>;
  refreshRustView(): Promise<RustSettingsView>;
  getCachedRustView(): RustSettingsView | null;
  saveRustSettings(next: RustSettings): Promise<RustSettingsView>;
  onRustSettingsSaved(listener: (view: RustSettingsView) => void): () => void;
  getPreferences(): Partial<WitCodeAppSettings>;
}

function deepEqualJson(left: unknown, right: unknown): boolean {
  return JSON.stringify(left ?? null) === JSON.stringify(right ?? null);
}

export function createSettingsStore(deps: SettingsStoreDeps): SettingsStore {
  const { invoke, storage, now } = deps;
  let workspacePath = deps.workspacePath.trim();
  let cachedRustView: RustSettingsView | null = null;
  let inflight: Promise<RustSettingsView> | null = null;
  const savedListeners = new Set<(view: RustSettingsView) => void>();

  const storedRaw = readJsonStorage<unknown>(storage, ZCODE_PREFS_STORAGE_KEY, null);
  let prefs: Partial<WitCodeAppSettings> = normalizeStoredZcodePreferences(storedRaw);

  function persistPreferences(): void {
    writeJsonStorage(storage, ZCODE_PREFS_STORAGE_KEY, prefs);
  }

  function notifySaved(view: RustSettingsView): void {
    for (const listener of [...savedListeners]) {
      try {
        listener(view);
      } catch (error) {
        console.error("[witcode] settings saved listener failed", error);
      }
    }
  }

  async function readFreshFromBackend(): Promise<RustSettingsView> {
    try {
      const raw = await invoke<unknown>("settings_get");
      const view = normalizeRustSettingsView(raw);
      cachedRustView = view;
      return view;
    } catch (error) {
      if (cachedRustView) {
        console.warn(
          "[witcode] settings_get 失败，使用缓存的设置视图：",
          formatInvokeError(error),
        );
        return cachedRustView;
      }
      throw new Error(`读取 WitCode 设置失败：${formatInvokeError(error)}`);
    }
  }

  async function getRustView(): Promise<RustSettingsView> {
    if (inflight) return inflight;
    inflight = readFreshFromBackend().finally(() => {
      inflight = null;
    });
    return inflight;
  }

  async function saveRustSettings(next: RustSettings): Promise<RustSettingsView> {
    try {
      await invoke("settings_save", { settings: next });
    } catch (error) {
      throw new Error(`保存 WitCode 设置失败：${formatInvokeError(error)}`);
    }

    let fresh: RustSettingsView;
    try {
      const raw = await invoke<unknown>("settings_get");
      fresh = normalizeRustSettingsView(raw);
    } catch (error) {
      console.warn(
        "[witcode] settings_save 成功但重新读取设置失败，使用提交值构造视图：",
        formatInvokeError(error),
      );
      const previous = cachedRustView;
      fresh = {
        ...next,
        secrets: previous?.secrets ?? { initialized: false, unlocked: false },
        configured_providers: previous?.configured_providers ?? [],
      };
    }
    cachedRustView = fresh;
    notifySaved(fresh);
    return fresh;
  }

  async function updateImpl(
    patch: Partial<AppSettings>,
    expectedAccountSettings?: Parameters<IServiceAccessor["settingService"]["update"]>[1],
  ): Promise<void> {
    const currentRust = await getRustView();
    const currentApp = mapRustSettingsToAppSettings(currentRust, prefs, now());

    if (expectedAccountSettings) {
      const keys = [
        "providerFamilyDomain",
        "providerFamilyConnectionSelections",
        "providerFamilyDomainUpdatedAt",
      ] as const;
      for (const key of keys) {
        if (
          !deepEqualJson(
            (currentApp as unknown as Record<string, unknown>)[key],
            (expectedAccountSettings as unknown as Record<string, unknown>)[key],
          )
        ) {
          throw new Error("设置已被修改，请刷新后重试");
        }
      }
    }

    const patchRecord = patch as Record<string, unknown>;
    const { nextRust } = resolveRustSettingsPatch(currentRust, patchRecord);
    const { updates, removals } = computeZcodePreferenceChanges(patchRecord);

    if (nextRust) {
      await saveRustSettings(nextRust);
    }

    const nextPrefs: Record<string, unknown> = { ...prefs };
    for (const [key, value] of Object.entries(updates)) {
      nextPrefs[key] = value;
    }
    for (const key of removals) {
      delete nextPrefs[key];
    }
    prefs = normalizeStoredZcodePreferences(nextPrefs);
    persistPreferences();
  }

  const settingService: IServiceAccessor["settingService"] = {
    get: async (): Promise<AppSettings> => {
      const view = await getRustView();
      return mapRustSettingsToAppSettings(view, prefs, now());
    },
    update: updateImpl,
    updateDataBaseDir: async () => {
      throw new Error(
        "WitCode 暂不支持在界面修改数据目录（dataBaseDir）：请通过应用配置指定数据目录后重启，并手动迁移已有数据。",
      );
    },
    getUserInstructions: async () => {
      const view = await getRustView();
      return {
        content: view.system_prompt,
        filePath: USER_INSTRUCTIONS_PATH,
      };
    },
    saveUserInstructions: async (content: string) => {
      if (typeof content !== "string") {
        throw new Error("系统提示词必须是字符串");
      }
      if (content.length > MAX_SYSTEM_PROMPT_CHARS) {
        throw new Error(`系统提示词不能超过 ${MAX_SYSTEM_PROMPT_CHARS} 个字符`);
      }
      // 复用 settingService 的校验与保存路径，确保 system_prompt 写入 Rust Settings。
      await settingService.update({ systemPrompt: content } as unknown as Partial<AppSettings>);
      return { filePath: USER_INSTRUCTIONS_PATH };
    },
  };

  return {
    service: settingService,
    getWorkspacePath: () => workspacePath,
    setWorkspacePath(path: string) {
      workspacePath = path.trim();
    },
    getRustView,
    refreshRustView: getRustView,
    getCachedRustView: () => cachedRustView,
    saveRustSettings,
    onRustSettingsSaved(listener) {
      savedListeners.add(listener);
      return () => {
        savedListeners.delete(listener);
      };
    },
    getPreferences: () => ({ ...prefs }),
  };
}
