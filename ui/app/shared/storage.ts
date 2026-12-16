export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem?(key: string): void;
}

/** 安全获取 localStorage；隐私模式、SSR 或 Node 测试环境下返回 null。 */
export function getDefaultStorage(): StorageLike | null {
  try {
    if (typeof globalThis.localStorage !== "undefined") {
      return globalThis.localStorage;
    }
  } catch {
    // 访问 localStorage 可能抛出 SecurityError
  }
  return null;
}

export function readJsonStorage<T>(
  storage: StorageLike | null,
  key: string,
  fallback: T,
): T {
  if (!storage) return fallback;
  try {
    const raw = storage.getItem(key);
    if (!raw) return fallback;
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

export function writeJsonStorage(
  storage: StorageLike | null,
  key: string,
  value: unknown,
): void {
  if (!storage) return;
  try {
    storage.setItem(key, JSON.stringify(value));
  } catch {
    // 存储空间不足或被禁用时忽略，仅影响 ZCode 界面偏好持久化
  }
}

export function removeStorageItem(
  storage: StorageLike | null,
  key: string,
): void {
  if (!storage) return;
  try {
    storage.removeItem?.(key);
  } catch {
    // ignore
  }
}
