import type {
  DesktopCommandId,
  DesktopTitleBarTheme,
  DesktopWindowChromeState,
  IPlatformService,
  Locale,
  RemoteTarget,
  WebRemoteControlStatus,
  WindowControlsOverlayMetrics,
} from "@zcode/shared";
import { DesktopCommandIds, resolveLocaleFromLanguageTag } from "@zcode/shared";
import { getDefaultStorage, type StorageLike } from "./shared/storage.js";
import { isTauriRuntime } from "./shared/tauri.js";

const DEVICE_ID_STORAGE_KEY = "witcode.device-id.v1";
const OAUTH_CALLBACK_EVENT = "witcode:oauth-callback";
const SETTINGS_CHANGED_EVENT = "witcode:settings-changed";

interface BrowserWindowLike {
  open?: (url?: string, target?: string, features?: string) => unknown;
  addEventListener?: (type: string, listener: (...args: any[]) => void) => void;
  removeEventListener?: (type: string, listener: (...args: any[]) => void) => void;
}

interface TauriWindowLike {
  minimize?: () => Promise<void>;
  maximize?: () => Promise<void>;
  unmaximize?: () => Promise<void>;
  close?: () => Promise<void>;
  isMaximized?: () => Promise<boolean>;
  setFullscreen?: (fullscreen: boolean) => Promise<void>;
  isFullscreen?: () => Promise<boolean>;
  onResized?: (handler: () => void) => Promise<() => void> | (() => void);
}

export interface CreateWitCodePlatformOptions {
  storage?: StorageLike | null;
  browserWindow?: BrowserWindowLike | null;
  tauriWindow?: TauriWindowLike | null;
  /** 测试用：覆盖 Tauri 运行时检测。 */
  tauriRuntime?: boolean;
}

function generateUuid(): string {
  try {
    const cryptoObj = globalThis.crypto as { randomUUID?: () => string } | undefined;
    if (cryptoObj?.randomUUID) return cryptoObj.randomUUID();
  } catch {
    // ignore
  }
  // RFC4122 v4 fallback
  return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, (char) => {
    const random = Math.floor(Math.random() * 16);
    const value = char === "x" ? random : (random & 0x3) | 0x8;
    return value.toString(16);
  });
}

function createDefaultChromeState(): DesktopWindowChromeState {
  return {
    isMaximized: false,
    macOSMajorVersion: null,
    supportsNativeRoundedCorners: false,
  };
}

export function createWitCodePlatform(
  options: CreateWitCodePlatformOptions = {},
): IPlatformService {
  const hasOwn = <K extends keyof CreateWitCodePlatformOptions>(key: K) =>
    Object.prototype.hasOwnProperty.call(options, key);
  const storage = hasOwn("storage") ? (options.storage ?? null) : getDefaultStorage();
  const browserWindow: BrowserWindowLike | null = hasOwn("browserWindow")
    ? (options.browserWindow ?? null)
    : typeof window !== "undefined"
      ? (window as unknown as BrowserWindowLike)
      : null;

  let memoryDeviceId: string | null = null;
  let chromeState = createDefaultChromeState();
  const chromeListeners = new Set<(state: DesktopWindowChromeState) => void>();
  const settingsListeners = new Set<() => void>();
  let chromeUnlisten: (() => void) | null = null;
  let chromeSubscribing: Promise<void> | null = null;

  async function getTauriWindow(): Promise<TauriWindowLike | null> {
    if (hasOwn("tauriWindow")) {
      return options.tauriWindow ?? null;
    }
    const available = hasOwn("tauriRuntime")
      ? options.tauriRuntime === true
      : isTauriRuntime();
    if (!available) return null;
    try {
      const windowModule = await import("@tauri-apps/api/window");
      return windowModule.getCurrentWindow() as unknown as TauriWindowLike;
    } catch {
      return null;
    }
  }

  function notifyChromeListeners(): void {
    for (const listener of [...chromeListeners]) {
      try {
        listener({ ...chromeState });
      } catch (error) {
        console.error("[witcode] window chrome listener failed", error);
      }
    }
  }

  async function refreshChromeState(): Promise<DesktopWindowChromeState> {
    const tauriWindow = await getTauriWindow();
    if (!tauriWindow || typeof tauriWindow.isMaximized !== "function") {
      return { ...chromeState };
    }
    try {
      const maximized = await tauriWindow.isMaximized();
      if (maximized !== chromeState.isMaximized) {
        chromeState = { ...chromeState, isMaximized: maximized };
        notifyChromeListeners();
      }
    } catch {
      // ignore detection errors
    }
    return { ...chromeState };
  }

  function ensureChromeSubscription(): void {
    if (chromeUnlisten || chromeSubscribing) return;
    chromeSubscribing = (async () => {
      const tauriWindow = await getTauriWindow();
      if (!tauriWindow || typeof tauriWindow.onResized !== "function") return;
      try {
        const unlisten = await tauriWindow.onResized(() => {
          void refreshChromeState();
        });
        if (typeof unlisten === "function") {
          chromeUnlisten = unlisten;
        }
      } catch {
        // ignore
      }
    })().finally(() => {
      chromeSubscribing = null;
    });
  }

  function getDeviceId(): string {
    if (storage) {
      try {
        const existing = storage.getItem(DEVICE_ID_STORAGE_KEY);
        if (existing && existing.trim().length > 0) return existing.trim();
      } catch {
        // ignore
      }
    }
    if (memoryDeviceId) return memoryDeviceId;
    const generated = generateUuid();
    memoryDeviceId = generated;
    if (storage) {
      try {
        storage.setItem(DEVICE_ID_STORAGE_KEY, generated);
      } catch {
        // ignore quota/security errors
      }
    }
    return generated;
  }

  function resolveBrowserLocale(): Locale {
    try {
      const nav = globalThis.navigator as Navigator | undefined;
      const language = nav?.language ?? nav?.languages?.[0] ?? "";
      if (language) return resolveLocaleFromLanguageTag(language);
    } catch {
      // ignore
    }
    return "zh-CN";
  }

  return {
    canSelectFilePath: false,
    canOpenLocalFiles: false,
    selectDirectory: () => Promise.resolve(null),
    selectFile: () => Promise.resolve(null),
    selectFiles: () => Promise.resolve([]),
    getPathForFile: () => null,
    createTempTextAttachment: () =>
      Promise.reject(
        new Error("WitCode 桌面适配层尚未接入临时文本附件创建能力"),
      ),
    onRemoteConnectionLog: () => () => {},
    onRemoteSessionClosed: () => () => {},
    activateOrSetWorkspace: () => Promise.resolve({ activated: false }),
    connectRemote: (_options: RemoteTarget) =>
      Promise.resolve({
        success: false,
        error: `WitCode 暂不支持远程连接（${_options.kind}）`,
      }),
    cancelPendingRemoteConnection: () => Promise.resolve(),
    startWebRemoteControl: () =>
      Promise.reject(new Error("WitCode 暂不支持 Web 远程控制")),
    stopWebRemoteControl: () => Promise.resolve(),
    getWebRemoteControlStatus: () =>
      Promise.resolve<WebRemoteControlStatus>({ status: "idle" }),
    disposeRemoteSession: () => Promise.resolve(),
    isDockerAvailable: () => Promise.resolve(false),
    listWSLDistros: () => Promise.resolve([]),
    listDockerContainers: () => Promise.resolve([]),
    listSSHConfigAliases: () => Promise.resolve([]),
    loadMcpFromUserDirectory: () => Promise.resolve({ servers: [] }),
    saveMcpToUserDirectory: () =>
      Promise.resolve({
        success: false,
        error: "WitCode 桌面适配层尚未接入 MCP 原生目录写入",
      }),
    migrateLegacyCommonMcp: () =>
      Promise.resolve({
        servers: {},
        totalCount: 0,
        importedCount: 0,
        skippedCount: 0,
      }),
    openExternal: (url: string) => {
      try {
        browserWindow?.open?.(url, "_blank", "noopener");
      } catch {
        // ignore popup failures
      }
    },
    openFeedback: () => Promise.resolve(),
    openCommunity: () => Promise.resolve(),
    canOpenCommunity: () => Promise.resolve(false),
    openInFileManager: () =>
      Promise.resolve({
        success: false,
        error: "WitCode 桌面适配层尚未接入系统文件管理器打开能力",
      }),
    openExternalFile: () =>
      Promise.resolve({
        success: false,
        error: "WitCode 桌面适配层尚未接入外部文件打开能力",
      }),
    registerOAuthState: () => {},
    onOAuthCallback: (callback: (url: string) => void) => {
      if (!browserWindow || typeof browserWindow.addEventListener !== "function") {
        return () => {};
      }
      const handler = (...args: any[]) => {
        const event = args[0] as { detail?: unknown } | undefined;
        const detail = event?.detail;
        const url =
          typeof detail === "string"
            ? detail
            : detail && typeof detail === "object" && typeof (detail as { url?: unknown }).url === "string"
              ? ((detail as { url: string }).url)
              : undefined;
        if (url) callback(url);
      };
      try {
        browserWindow.addEventListener(OAUTH_CALLBACK_EVENT, handler);
      } catch {
        return () => {};
      }
      return () => {
        try {
          browserWindow.removeEventListener?.(OAUTH_CALLBACK_EVENT, handler);
        } catch {
          // ignore
        }
      };
    },
    onPaymentCallback: () => () => {},
    onShareImport: () => () => {},
    notifyRendererReady: () => {},
    reportTelemetryEvent: () => Promise.resolve(),
    reportArmsCustomEvent: () => Promise.resolve(),
    showTaskNotification: () => {},
    syncWindowTabs: () => {},
    syncWindowUnreadCount: () => {},
    syncActiveTaskSession: () => {},
    syncAppSettings: (patch) => {
      for (const listener of [...settingsListeners]) {
        try {
          listener();
        } catch (error) {
          console.error("[witcode] settings changed listener failed", error);
        }
      }
      try {
        // 将设置变更同步成浏览器事件，供同一渲染进程内的其它订阅者感知。
        if (typeof CustomEvent !== "undefined") {
          const event = new CustomEvent(SETTINGS_CHANGED_EVENT, {
            detail: { keys: Object.keys(patch ?? {}) },
          });
          (globalThis as { dispatchEvent?: (event: Event) => boolean }).dispatchEvent?.(
            event,
          );
        }
      } catch {
        // ignore
      }
    },
    onSettingsChanged: (callback: () => void) => {
      settingsListeners.add(callback);
      return () => {
        settingsListeners.delete(callback);
      };
    },
    onFocusTab: () => () => {},
    onNewTab: () => () => {},
    onCloseActiveContextRequest: () => () => {},
    onOpenBrowserUrl: () => () => {},
    onNewTask: () => () => {},
    onOpenWorkspace: () => () => {},
    onWindowFullscreenChanged: () => () => {},
    onTaskNotificationClick: () => () => {},
    exportLogs: () =>
      Promise.resolve({
        success: false,
        error: "WitCode 桌面适配层尚未接入日志导出",
      }),
    captureWindowScreenshot: () => Promise.resolve(null),
    importChromeBrowserData: () =>
      Promise.resolve({
        success: false,
        cookies: { imported: 0, skipped: 0, failed: 0 },
        localStorage: {
          originsImported: 0,
          entriesImported: 0,
          originsSkipped: 0,
          originsFailed: 0,
        },
        error: "chrome_import_not_supported" as const,
      }),
    clearEmbeddedBrowserData: () =>
      Promise.resolve({
        success: false,
        error: "WitCode 未启用内置浏览器",
      }),
    onUpdateReady: () => () => {},
    onUpdateCheckResult: () => () => {},
    onUpdateStateChanged: () => () => {},
    getUpdateState: () => Promise.resolve({ kind: "idle", enabled: false }),
    downloadUpdate: () => Promise.resolve(),
    cancelUpdateDownload: () => Promise.resolve(),
    getDesktopSessionActivity: () =>
      Promise.resolve({ runningAgentSessionCount: 0 }),
    getDesktopZoomLevel: () => Promise.resolve({ zoomLevel: 0 }),
    onDesktopZoomLevelChanged: () => () => {},
    onPostUpdateReleaseNotes: () => () => {},
    acknowledgePostUpdateReleaseNotes: () => Promise.resolve(),
    skipUpdateVersion: () => Promise.resolve(),
    quitAndInstallUpdate: () => Promise.resolve(),
    getInstalledEditors: () => Promise.resolve([]),
    getFileApplications: () => Promise.resolve([]),
    openFileWithApplication: () =>
      Promise.resolve({ success: false, error: "not_supported" }),
    openInEditor: () =>
      Promise.resolve({
        success: false,
        error: "WitCode 桌面适配层尚未接入外部编辑器打开能力",
      }),
    executeDesktopCommand: async (command: DesktopCommandId) => {
      const tauriWindow = await getTauriWindow();
      if (!tauriWindow) return undefined;
      switch (command) {
        case DesktopCommandIds.MinimizeWindow: {
          await tauriWindow.minimize?.();
          return undefined;
        }
        case DesktopCommandIds.ToggleMaximizeWindow: {
          if (!tauriWindow.isMaximized) return undefined;
          const maximized = await tauriWindow.isMaximized();
          if (maximized) {
            await tauriWindow.unmaximize?.();
          } else {
            await tauriWindow.maximize?.();
          }
          await refreshChromeState();
          return undefined;
        }
        case DesktopCommandIds.CloseWindow: {
          await tauriWindow.close?.();
          return undefined;
        }
        case DesktopCommandIds.ToggleFullScreen: {
          if (tauriWindow.isFullscreen && tauriWindow.setFullscreen) {
            const fullscreen = await tauriWindow.isFullscreen();
            await tauriWindow.setFullscreen(!fullscreen);
          } else if (tauriWindow.isMaximized) {
            const maximized = await tauriWindow.isMaximized();
            if (maximized) await tauriWindow.unmaximize?.();
            else await tauriWindow.maximize?.();
            await refreshChromeState();
          }
          return undefined;
        }
        default:
          return undefined;
      }
    },
    getDesktopWindowChromeState: () => refreshChromeState(),
    onDesktopWindowChromeStateChanged: (handler) => {
      chromeListeners.add(handler);
      ensureChromeSubscription();
      void refreshChromeState();
      return () => {
        chromeListeners.delete(handler);
      };
    },
    getWindowControlsOverlayMetrics: (): WindowControlsOverlayMetrics | null => null,
    setApplicationLocale: (_locale: Locale) => Promise.resolve(),
    setTitleBarTheme: (_theme: DesktopTitleBarTheme) => Promise.resolve(),
    getSystemLocale: () => Promise.resolve(resolveBrowserLocale()),
    getDeviceId,
  };
}
