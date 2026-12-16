import { describe, expect, it, vi } from "vitest";
import { DesktopCommandIds } from "@zcode/shared";
import { createWitCodePlatform } from "./platform.js";
import type { StorageLike } from "./shared/storage.js";

class MemoryStorage implements StorageLike {
  readonly values = new Map<string, string>();
  getItem(key: string): string | null {
    return this.values.get(key) ?? null;
  }
  setItem(key: string, value: string): void {
    this.values.set(key, value);
  }
  removeItem(key: string): void {
    this.values.delete(key);
  }
}

class FakeBrowserWindow {
  readonly listeners = new Map<string, Set<(...args: any[]) => void>>();
  readonly open = vi.fn();
  addEventListener(type: string, listener: (...args: any[]) => void): void {
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(listener);
  }
  removeEventListener(type: string, listener: (...args: any[]) => void): void {
    this.listeners.get(type)?.delete(listener);
  }
  emit(type: string, event?: unknown): void {
    for (const listener of [...(this.listeners.get(type) ?? [])]) {
      listener(event);
    }
  }
}

class FakeTauriWindow {
  maximized = false;
  fullscreen = false;
  resizedHandler: (() => void) | null = null;
  readonly minimize = vi.fn(async () => {});
  readonly maximize = vi.fn(async () => {
    this.maximized = true;
  });
  readonly unmaximize = vi.fn(async () => {
    this.maximized = false;
  });
  readonly close = vi.fn(async () => {});
  readonly isMaximized = vi.fn(async () => this.maximized);
  readonly setFullscreen = vi.fn(async (value: boolean) => {
    this.fullscreen = value;
  });
  readonly isFullscreen = vi.fn(async () => this.fullscreen);
  readonly onResized = vi.fn((handler: () => void) => {
    this.resizedHandler = handler;
    return () => {
      this.resizedHandler = null;
    };
  });
}

describe("createWitCodePlatform", () => {
  it("persists a stable UUID device id via storage", () => {
    const storage = new MemoryStorage();
    const platform1 = createWitCodePlatform({ storage, tauriRuntime: false });
    const id1 = platform1.getDeviceId();
    expect(id1).toMatch(
      /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i,
    );
    expect(platform1.getDeviceId()).toBe(id1);
    expect(storage.getItem("witcode.device-id.v1")).toBe(id1);

    const platform2 = createWitCodePlatform({ storage, tauriRuntime: false });
    expect(platform2.getDeviceId()).toBe(id1);

    const other = createWitCodePlatform({ storage: new MemoryStorage(), tauriRuntime: false });
    expect(other.getDeviceId()).not.toBe(id1);
  });

  it("opens external URLs safely and handles OAuth callback event disposal", () => {
    const browserWindow = new FakeBrowserWindow();
    const platform = createWitCodePlatform({
      storage: new MemoryStorage(),
      browserWindow: browserWindow as never,
      tauriRuntime: false,
    });

    platform.openExternal("https://example.com/docs");
    expect(browserWindow.open).toHaveBeenCalledWith(
      "https://example.com/docs",
      "_blank",
      "noopener",
    );

    const received: string[] = [];
    const dispose = platform.onOAuthCallback((url) => received.push(url));
    expect(typeof dispose).toBe("function");
    browserWindow.emit("witcode:oauth-callback", {
      detail: { url: "witcode://oauth/callback?code=abc" },
    });
    expect(received).toEqual(["witcode://oauth/callback?code=abc"]);
    dispose();
    browserWindow.emit("witcode:oauth-callback", {
      detail: "witcode://oauth/callback?code=ignored",
    });
    expect(received).toHaveLength(1);
  });

  it("handles directory selection, locale, update state and unsupported capabilities safely", async () => {
    const platform = createWitCodePlatform({
      storage: new MemoryStorage(),
      browserWindow: new FakeBrowserWindow() as never,
      tauriRuntime: false,
    });
    await expect(platform.selectDirectory()).resolves.toBeNull();
    await expect(platform.selectFile()).resolves.toBeNull();
    await expect(platform.selectFiles!()).resolves.toEqual([]);
    await expect(platform.activateOrSetWorkspace("/ws")).resolves.toEqual({ activated: false });
    await expect(platform.getSystemLocale!()).resolves.toBe("zh-CN");
    await expect(platform.getUpdateState!()).resolves.toEqual({ kind: "idle", enabled: false });
    await expect(platform.getDesktopWindowChromeState!()).resolves.toMatchObject({
      isMaximized: false,
    });
    expect(platform.getWindowControlsOverlayMetrics!()).toBeNull();
    await expect(platform.startWebRemoteControl({} as never)).rejects.toThrow(/暂不支持/);
    const dispose = platform.onOAuthCallback(() => {});
    expect(typeof dispose).toBe("function");
    dispose();
  });

  it("executes Tauri window commands and propagates maximized state", async () => {
    const tauriWindow = new FakeTauriWindow();
    const platform = createWitCodePlatform({
      storage: new MemoryStorage(),
      browserWindow: new FakeBrowserWindow() as never,
      tauriWindow: tauriWindow as never,
      tauriRuntime: true,
    });

    await platform.executeDesktopCommand(DesktopCommandIds.MinimizeWindow);
    expect(tauriWindow.minimize).toHaveBeenCalledTimes(1);

    await platform.executeDesktopCommand(DesktopCommandIds.ToggleMaximizeWindow);
    expect(tauriWindow.maximize).toHaveBeenCalledTimes(1);
    const stateAfterMaximize = await platform.getDesktopWindowChromeState!();
    expect(stateAfterMaximize.isMaximized).toBe(true);

    const changes: boolean[] = [];
    const dispose = platform.onDesktopWindowChromeStateChanged?.((state) => {
      changes.push(state.isMaximized);
    });
    expect(typeof dispose).toBe("function");
    // onResized 订阅建立后，模拟窗口取消最大化并触发重绘事件
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    expect(tauriWindow.resizedHandler).not.toBeNull();
    tauriWindow.maximized = false;
    tauriWindow.resizedHandler?.();
    await new Promise<void>((resolve) => setTimeout(resolve, 0));
    expect(changes).toContain(false);

    tauriWindow.maximized = true;
    await platform.executeDesktopCommand(DesktopCommandIds.ToggleMaximizeWindow);
    expect(tauriWindow.unmaximize).toHaveBeenCalledTimes(1);

    await platform.executeDesktopCommand(DesktopCommandIds.CloseWindow);
    expect(tauriWindow.close).toHaveBeenCalledTimes(1);

    await platform.executeDesktopCommand(DesktopCommandIds.ToggleFullScreen);
    expect(tauriWindow.setFullscreen).toHaveBeenCalledWith(true);

    dispose?.();
  });

  it("stays a no-op for window commands outside Tauri runtime", async () => {
    const platform = createWitCodePlatform({
      storage: new MemoryStorage(),
      browserWindow: new FakeBrowserWindow() as never,
      tauriWindow: null,
      tauriRuntime: false,
    });
    await expect(
      platform.executeDesktopCommand(DesktopCommandIds.MinimizeWindow),
    ).resolves.toBeUndefined();
    await expect(
      platform.executeDesktopCommand(DesktopCommandIds.CloseWindow),
    ).resolves.toBeUndefined();
  });
});
