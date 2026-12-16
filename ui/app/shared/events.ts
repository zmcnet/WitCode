export interface Disposable {
  dispose(): void;
}

export type EventListener<T> = (payload: T) => void;

/** 与 ZCode `Event<T>` 契约一致：订阅后同步返回 IDisposable。 */
export type EventSubscription<T> = (listener: EventListener<T>) => Disposable;

export const emptyEvent = <T,>(_listener: EventListener<T>): Disposable => ({
  dispose() {},
});

export interface EventEmitter<T> {
  readonly event: EventSubscription<T>;
  emit(payload: T): void;
  listenerCount(): number;
  clear(): void;
}

/**
 * 同步事件发射器：订阅立即生效并返回幂等 dispose；单个监听器抛错不会中断其余监听器。
 */
export function createEventEmitter<T>(options?: {
  onListenerError?: (error: unknown) => void;
}): EventEmitter<T> {
  const listeners = new Set<EventListener<T>>();
  const handleError =
    options?.onListenerError ??
    ((error: unknown) => {
      console.error("[witcode] service event listener failed", error);
    });

  const event: EventSubscription<T> = (listener) => {
    listeners.add(listener);
    let disposed = false;
    return {
      dispose() {
        if (disposed) return;
        disposed = true;
        listeners.delete(listener);
      },
    };
  };

  return {
    event,
    emit(payload: T) {
      for (const listener of [...listeners]) {
        try {
          listener(payload);
        } catch (error) {
          handleError(error);
        }
      }
    },
    listenerCount() {
      return listeners.size;
    },
    clear() {
      listeners.clear();
    },
  };
}

/** 对监听器列表逐个执行并收集异常，返回是否全部成功（供不需要订阅语义的回调字段使用）。 */
export function notifyCallbacks<T>(
  listeners: Iterable<(payload: T) => void>,
  payload: T,
): void {
  for (const listener of [...listeners]) {
    try {
      listener(payload);
    } catch (error) {
      console.error("[witcode] callback failed", error);
    }
  }
}
