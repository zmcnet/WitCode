import { emptyEvent, type Disposable } from "../shared/events.js";

/**
 * 为未实现的服务成员提供一致的降级语义：
 * - `onDynamicXxx(arg)` 同步返回 Event（调用后返回 IDisposable）；
 * - `onXxx` 本身是 Event，同步返回 IDisposable；
 * - 其他方法返回 rejected Promise（中文错误），不静默伪造成功。
 * 显式提供的 handlers 优先。
 */
export function createFallbackService<T extends object>(
  serviceName: string,
  handlers: Partial<T>,
): T {
  return new Proxy(handlers, {
    get(target, property, receiver) {
      if (typeof property !== "string") {
        return Reflect.get(target, property, receiver);
      }
      if (Object.prototype.hasOwnProperty.call(target, property)) {
        return Reflect.get(target, property, receiver);
      }
      if (/^onDynamic[A-Z]/.test(property)) {
        return () => emptyEvent;
      }
      if (/^on[A-Z]/.test(property)) {
        return emptyEvent;
      }
      return async (..._args: unknown[]) => {
        throw new Error(
          `${serviceName}.${property} 尚未在 WitCode 桌面适配层中实现`,
        );
      };
    },
  }) as T;
}

export function createUnavailableService<T extends object>(serviceName: string): T {
  return createFallbackService<T>(serviceName, {});
}

/** 用于把 web home-only 基线里的最小空结果对象显式放宽为 Partial<T>（保留运行时形状）。 */
export function looseHandlers<T extends object>(
  handlers: Record<string, unknown>,
): Partial<T> {
  return handlers as Partial<T>;
}

export function noopDisposable(): Disposable {
  return { dispose() {} };
}
